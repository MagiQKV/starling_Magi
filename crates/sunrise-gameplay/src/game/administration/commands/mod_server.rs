use super::{Dim, vehicle_teleport::TeleportMotion};
use crate::game::commands::OtherEntity;
use crate::game::commands::R;
use crate::game::commands::Target;
use crate::game::commands::err;
use crate::game::commands::format_double;
use crate::game::commands::formatted_command_failure;
use crate::game::commands::percent_f;
use crate::game::commands::texts;
use crate::game::commands::without_knots;
use crate::game::commands::wrap_degrees;
use crate::game::server_side::lan_entities::{advance_entity_id_counter, commit_next_entity_id};
use crate::game::server_side::levels::{LevelId, NotEntered};
#[cfg(test)]
use crate::game::server_side::server_lifecycle::interrupted_turn_tests::{
    Cut as TurnCut, probe as turn_probe,
};
use mod_api::CommandFeedback;
use sunrise_command::{
    Arg, CommandError, Context,
    args::{Coordinates, GameMode, ItemInput, Selector},
};
use sunrise_core::{geometry::Vec3, java_number::float_to_string};
use sunrise_game_data::{
    gamerules::Value,
    text::{self, Text},
};
use sunrise_gameplay_common::game::transactions::entities::EntityRemovalGameExt as _;
use sunrise_items::items::ItemStack;
use sunrise_protocol::packets::play::{self, Clientbound as C};
use sunrise_sim::lan::PlayerKey;
use sunrise_sim::mobs::{MobEntityMut, MobSyncedRef, mob_read, mob_synced_ref};
use sunrise_world::registry::BlockStateId;

#[path = "compute_server.rs"]
pub(in crate::game) mod compute;

#[path = "data_server.rs"]
pub mod data;

#[path = "execute_server.rs"]
pub mod execute;

#[path = "extra_server.rs"]
pub(in crate::game) mod extra;

#[path = "give_server.rs"]
pub(in crate::game) mod give;

#[path = "items_server.rs"]
pub(in crate::game) mod items;

#[path = "misc_server.rs"]
pub(in crate::game) mod misc;

#[path = "place_server.rs"]
pub(in crate::game) mod place;

#[path = "players_server.rs"]
pub(in crate::game) mod players;

#[path = "position_args_server.rs"]
pub(in crate::game) mod position_args;

#[path = "pregen_server.rs"]
pub(in crate::game) mod pregen;

#[path = "profiles_server.rs"]
pub(in crate::game) mod profiles;

#[path = "selectors_server.rs"]
pub(in crate::game) mod selectors;

#[path = "targets_server.rs"]
pub(in crate::game) mod targets;

#[path = "terrain_cmds_server.rs"]
pub(in crate::game) mod terrain_cmds;

#[path = "test_locate_server.rs"]
pub(in crate::game) mod test_locate;

#[path = "test_runs_server.rs"]
pub(in crate::game) mod test_runs;

#[path = "text_commands_server.rs"]
pub(in crate::game) mod text_commands;

#[path = "world_cmds_server.rs"]
pub mod world_cmds;

/// One checked `/give` delivery: its target, UUID and record; the level and body are admitted at delivery.
struct GiveStep {
    target: Target,
    uuid: Option<[i32; 4]>,
    key: PlayerKey,
}

/// What `/give` delivered: each completed target in selector order, and the one that faulted.
#[derive(Default)]
struct GiveOutcome {
    completed: Vec<PlayerKey>,
    faulted: Option<PlayerKey>,
}

impl crate::game::ServerGame<'_> {
    /// `CommandSource.acceptsSuccess`: a player's source takes success feedback while
    /// `send_command_feedback` is on; the server console's and an RCON client's always do.
    pub(in crate::game::server_side) fn accepts_success(&self) -> bool {
        self.native_console_source()
            || self.server.console_broadcast.is_some()
            || self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::SEND_COMMAND_FEEDBACK)
    }
    /// `CommandSourceStack.getDisplayName` for the admin line: the executing
    /// entity's name, read where `execute in` put the command (`source.level`,
    /// in place); a command-block minecart executing as itself, and a command
    /// block's own name, in the origin's level; the server's for the console.
    pub(in crate::game::server_side) fn admin_display_name(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Text {
        let Some((entity, own_cart)) = self.server.command_source.as_ref().map(|source| {
            (
                source.entity,
                source.cart.is_some() && source.entity == source.cart.map(Target::Cart),
            )
        }) else {
            return if self.server.console_broadcast.is_some() || self.native_console_source() {
                self.server_name()
            } else {
                self.source_display_name(lp)
            };
        };
        match entity {
            Some(_) if !own_cart => self.source_display_name(lp),
            _ => self
                .in_origin_level(lp, |g, lp| g.source_display_name(lp))
                .unwrap_or_else(|why| {
                    log::warn!("origin name dropped, the origin level cannot be entered: {why}");
                    self.server_name()
                }),
        }
    }
    /// `CommandSourceStack.broadcastToAdmins` when the origin informs the
    /// operators: `[name: message]` (`chat.type.admin`, gray and italic, with
    /// the source's display name: the `execute as` entity's, else the block's,
    /// minecart's or server's). Under `send_command_feedback` every other
    /// operator gets it (`PlayerList.isOp`, queued while the command runs;
    /// `send_admin_feedback` sends it). Under `log_admin_commands` the server's
    /// log gets it, unless the server's console is the source. Neither rule
    /// gates the other.
    pub(in crate::game::server_side) fn broadcast_to_admins(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        message: Text,
    ) {
        if !self.should_inform_admins(lp) {
            return;
        }
        let rules = &self.common.ui.rules;
        let ops = rules.bool_at(sunrise_game_data::gamerules::vanilla::SEND_COMMAND_FEEDBACK);
        // `source != server`: RCON is a source of its own and is logged.
        let console_source = (self.server.console_broadcast.is_some()
            || self.native_console_source())
            && !self.server.rcon_source;
        let log = !console_source
            && rules.bool_at(sunrise_game_data::gamerules::vanilla::LOG_ADMIN_COMMANDS);
        if !ops && !log {
            return;
        }
        let who = self.admin_display_name(lp);
        let line = Text::translate("chat.type.admin", &[who, message])
            .with_color(text::GRAY)
            .italic();
        if log {
            self.log_server_system_message(&line);
        }
        if ops {
            // The player whose command it is never hears it back; a block's,
            // minecart's or console's line has no such player.
            let origin_is_player = self.server.console_broadcast.is_none()
                && self
                    .server
                    .command_source
                    .as_ref()
                    .is_none_or(|s| s.origin_player);
            let source = if origin_is_player {
                self.server.players.actor_conn()
            } else {
                None
            };
            self.server.admin_feedback.push((line, source));
        }
    }
    pub(in crate::game::server_side) fn clone_between(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
        a: [i32; 3],
        b: [i32; 3],
        dest: [i32; 3],
        from_dim: Dim,
        to_dim: Dim,
    ) -> R<i32> {
        let min = [a[0].min(b[0]), a[1].min(b[1]), a[2].min(b[2])];
        let max = [a[0].max(b[0]), a[1].max(b[1]), a[2].max(b[2])];
        let size = [max[0] - min[0], max[1] - min[1], max[2] - min[2]];
        let dmax = [dest[0] + size[0], dest[1] + size[1], dest[2] + size[2]];
        let overlap = (0..3).all(|i| dest[i] <= max[i] && dmax[i] >= min[i]);
        let moving = ctx.has("move");
        // Mode.canOverlap: only the normal mode refuses overlapping regions.
        if !ctx.has("force") && !moving && from_dim == to_dim && overlap {
            return Err(err("commands.clone.overlap", &[]));
        }
        let area = (0..3).map(|i| i64::from(size[i] + 1)).product::<i64>();
        let limit = self
            .common
            .ui
            .rules
            .int_at(sunrise_game_data::gamerules::vanilla::MAX_BLOCK_MODIFICATIONS);
        if area > i64::from(limit) {
            return Err(err("commands.clone.toobig", &[&limit, &area]));
        }
        // CloneCommands.clone: every column of both boxes must be loaded, in each level.
        self.clone_boxes_loaded(lp, [(from_dim, a, b), (to_dim, dest, dmax)])?;
        // CloneCommands.clone: the destination level being a Debug world fails it.
        if self.server.world_debug {
            return Err(err("commands.clone.failed", &[]));
        }
        let filter = match ctx.get("filter") {
            Some(Arg::Block(f)) => Some(f.clone()),
            _ => None,
        };
        let masked = ctx.has("masked");
        let copies = self.in_clone_level(lp, from_dim, |g, lp| -> R<Vec<_>> {
            let mut copies = Vec::new();
            for y in min[1]..=max[1] {
                for z in min[2]..=max[2] {
                    for x in min[0]..=max[0] {
                        let s = lp.common.lv.world.block(x, y, z);
                        if masked && g.common.res.facts().is_air(s) {
                            continue;
                        }
                        if let Some(f) = &filter
                            && !g.block_matches(lp, f, [x, y, z])
                        {
                            continue;
                        }
                        copies.push((
                            [x, y, z],
                            [
                                dest[0] + x - min[0],
                                dest[1] + y - min[1],
                                dest[2] + z - min[2],
                            ],
                            s,
                            g.clone_block_payload(lp, (x, y, z)),
                        ));
                    }
                }
            }
            if moving {
                for (from, ..) in &copies {
                    g.place_state(lp, *from, lp.common.lv.world.air, true, false)?;
                }
            }
            Ok(copies)
        })?;
        self.in_clone_level(lp, to_dim, |g, lp| {
            let strict = ctx.has("strict");
            // CloneCommands.clone sets every destination to a barrier first, so
            // each copied state but a barrier counts as placed.
            let barrier = g
                .common
                .pack
                .assets
                .registry
                .default_state("minecraft:barrier");
            let mut count = 0;
            for (_, to, s, payload) in copies {
                g.discard_clone_loot(lp, to);
                g.place_state(lp, to, s, strict, false)?;
                // CloneCommands.clone counts a block only when Level.setBlock returned true.
                if g.clone_writable(lp, to) && Some(s) != barrier {
                    count += 1;
                }
                g.apply_clone_payload(lp, to, payload);
            }
            // LevelTicks.copyAreaFrom: the block ticks pending anywhere in the
            // source box go to the same offset in the destination, before the
            // command can fail on an empty count.
            {
                use sunrise_core::position::BlockPos;
                lp.common.lv.block_ticks.blocks.copy_area(
                    sunrise_core::ticks::TickArea::new(
                        BlockPos::new(min[0], min[1], min[2]),
                        BlockPos::new(max[0], max[1], max[2]),
                    ),
                    BlockPos::new(dest[0] - min[0], dest[1] - min[1], dest[2] - min[2]),
                );
            }
            if count == 0 {
                return Err(err("commands.clone.failed", &[]));
            }
            Ok(count)
        })
    }
    pub(in crate::game) fn clone_levels(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let here = lp.common.lv.dim();
        let source_level = self
            .server
            .command_source
            .as_ref()
            .map_or(lp.common.lv.dim(), |s| s.dim());
        // The coordinates, from the command's own source, before any level moves.
        let position = |name: &str| -> R<[i32; 3]> {
            let c = self
                .coords(ctx, name)
                .ok_or_else(|| err("argument.pos.missing.int", &[]))?;
            Ok(self.resolve_coords(lp, &c).map(|v| v.floor() as i32))
        };
        let (a, b, dest) = (
            position("begin")?,
            position("end")?,
            position("destination")?,
        );
        let from_dim = self.clone_dimension(ctx, "sourceDimension")?;
        self.clone_loaded(lp, from_dim, here, source_level, a)?;
        self.clone_loaded(lp, from_dim, here, source_level, b)?;
        let to_dim = self.clone_dimension(ctx, "targetDimension")?;
        self.clone_loaded(lp, to_dim, here, source_level, dest)?;
        self.clone_between(
            lp,
            ctx,
            a,
            b,
            dest,
            from_dim.unwrap_or(here),
            to_dim.unwrap_or(here),
        )
    }
    pub(in crate::game::server_side) fn cmd_fill(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let a = self.block_pos_arg(lp, ctx, "from")?;
        let b = self.block_pos_arg(lp, ctx, "to")?;
        let Some(Arg::Block(block)) = ctx.get("block").cloned() else {
            return Ok(0);
        };
        let filter = match ctx.get("filter") {
            Some(Arg::Block(f)) => Some(f.clone()),
            _ => None,
        };
        let min = [a[0].min(b[0]), a[1].min(b[1]), a[2].min(b[2])];
        let max = [a[0].max(b[0]), a[1].max(b[1]), a[2].max(b[2])];
        let area = (0..3)
            .map(|i| i64::from(max[i] - min[i] + 1))
            .product::<i64>();
        let limit = self
            .common
            .ui
            .rules
            .int_at(sunrise_game_data::gamerules::vanilla::MAX_BLOCK_MODIFICATIONS);
        if area > i64::from(limit) {
            return Err(err("commands.fill.toobig", &[&limit, &area]));
        }
        // FillCommand.fillBlocks: `ServerLevel.isDebug` fails it.
        if self.server.world_debug {
            return Err(err("commands.fill.failed", &[]));
        }
        let state = self.block_state(&block)?;
        let (hollow, outline, destroy, strict, keep) = (
            ctx.has("hollow"),
            ctx.has("outline"),
            ctx.has("destroy"),
            ctx.has("strict"),
            ctx.has("keep"),
        );
        let normalize_note = !strict
            && self
                .common
                .res
                .behaviours()
                .data(state)
                .is(sunrise_world::level::classes::Class::Note);
        let mut count = 0;
        // What was placed, and what it replaced, for the notices after the last block.
        let mut updated: Vec<([i32; 3], BlockStateId)> = Vec::new();
        // Whether the filter takes a state, worked out once per state: a fill visits up to 32768 blocks of a handful
        // of states, and matching a tag is a name lookup.
        let mut matched = sunrise_level::fast_hash::FxHashMap::default(); // LOOKUP
        // A tag can change a block entity whose block is already in place.
        let plain = !(destroy || hollow || outline) && block.nbt.is_none();
        for y in min[1]..=max[1] {
            for z in min[2]..=max[2] {
                for x in min[0]..=max[0] {
                    let current = lp.common.lv.world.block(x, y, z);
                    if keep && !self.common.res.facts().is_air(current) {
                        continue;
                    }
                    // Already the block it would become: nothing to place (place_state would do nothing either).
                    // `BlockInput.place` can change a note's instrument even
                    // when the raw input equals the current state.
                    if plain && current == state && !normalize_note {
                        continue;
                    }
                    if let Some(f) = &filter {
                        // (a filter with NBT reads each block's own block entity)
                        let ok = if f.nbt.is_some() {
                            self.block_matches(lp, f, [x, y, z])
                        } else {
                            match matched.get(&current) {
                                Some(&ok) => ok,
                                None => {
                                    let ok = self.command_block_state_matches(f, current);
                                    matched.insert(current, ok);
                                    ok
                                }
                            }
                        };
                        if !ok {
                            continue;
                        }
                    }
                    let edge = x == min[0]
                        || x == max[0]
                        || y == min[1]
                        || y == max[1]
                        || z == min[2]
                        || z == max[2];
                    let mut affected = false;
                    if destroy && !self.common.res.facts().is_air(current) {
                        self.destroy_block_dropping(lp, [x, y, z])?;
                        affected = true;
                    }
                    let core = (outline || hollow) && !edge;
                    let target = if core {
                        if outline {
                            if affected {
                                count += 1;
                            }
                            continue;
                        }
                        lp.common.lv.world.air
                    } else {
                        state
                    };
                    let target = if normalize_note && target == state {
                        self.block_input_state(lp, [x, y, z], &block, target, strict)?
                    } else {
                        target
                    };
                    let previous = lp.common.lv.world.block(x, y, z);
                    let placed = self.place_state(lp, [x, y, z], target, strict, true)?;
                    // BlockInput.place loads the tag into the block entity now
                    // there; a tag that changed it counts the block as placed.
                    // A hollow fill's core is plain air.
                    let loaded = !core
                        && block
                            .nbt
                            .as_deref()
                            .is_some_and(|nbt| self.load_block_entity_nbt(lp, [x, y, z], nbt));
                    if placed || loaded {
                        count += 1;
                        if !strict {
                            updated.push(([x, y, z], previous));
                        }
                    } else if affected {
                        count += 1;
                    }
                }
            }
        }
        // FillCommand.fillBlocks: every block is in before any neighbour hears of one.
        for (pos, previous) in updated {
            self.update_neighbours_on_block_set(lp, pos, previous)?;
        }
        if count == 0 {
            return Err(err("commands.fill.failed", &[]));
        }
        self.feedback(lp, Text::tr("commands.fill.success", &[&count]));
        Ok(count)
    }
    pub fn cmd_gamerule(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let Some(name) = ctx.literals.get(1).cloned() else {
            return Ok(0);
        };
        let Some(rule) = self.common.ui.rules.rule(&name).cloned() else {
            return Ok(0);
        };
        // GameRule.id(): only the default namespace is omitted in messages.
        let rule_id = rule.name.strip_prefix("minecraft:").unwrap_or(&rule.name);
        let current = self.common.ui.rules.get(&rule.name).unwrap_or(rule.default);
        let value = match ctx.get("value") {
            Some(Arg::Bool(b)) => Value::Bool(*b),
            Some(Arg::Int(i)) => Value::Int(*i),
            _ => {
                self.feedback_unbroadcast(
                    lp,
                    Text::tr("commands.gamerule.query", &[&rule_id, &current]),
                );
                return Ok(match current {
                    Value::Bool(b) => i32::from(b),
                    Value::Int(i) => i,
                });
            }
        };
        if current == value {
            return Err(err("commands.gamerule.not_set", &[&rule_id, &value]));
        }
        let actor = self.common.native_lifecycle.epoch().and_then(|epoch| {
            let record = self
                .server
                .players
                .record_token(self.server.players.actor()?)?;
            Some(mod_api::__private::game::player_ref(
                epoch,
                record,
                self.server.players.actor_uuid()?,
            ))
        });
        self.set_game_rule(lp, &rule, value, actor);
        self.feedback(lp, Text::tr("commands.gamerule.set", &[&rule_id, &value]));
        Ok(match value {
            Value::Bool(b) => i32::from(b),
            Value::Int(i) => i,
        })
    }
    pub(in crate::game::server_side) fn cmd_give(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let Some(Arg::Item(ItemInput { id, components, .. })) = ctx.get("item").cloned() else {
            return Ok(0);
        };
        let (damage, extra) = match components
            .as_deref()
            .map(sunrise_items::item_data::command_components)
        {
            Some(Ok(tag)) => sunrise_items::item_data::decode_components(Some(&tag)),
            Some(Err(e)) => return Err(CommandError::new(Text::literal(e))),
            None => (0, None),
        };
        let prototype = ItemStack {
            item: id.as_str().into(),
            count: 1,
            damage,
            extra,
        };
        let count = Self::int(ctx, "count").unwrap_or(1);
        let targets = self.entities(lp, ctx, "targets", true)?;
        let max_stack = self.items().get(&id).map_or(64, |i| i.max_stack) as i32;
        // A native mod's item can stack far past vanilla's 99: saturate rather
        // than overflow on a size near i32::MAX.
        let limit = max_stack.saturating_mul(100);
        if count > limit {
            return Err(CommandError::new(Text::translate(
                "commands.give.failed.toomanyitems",
                &[
                    Text::literal(limit.to_string()),
                    self.stack_display_name(&prototype),
                ],
            )));
        }
        // An air stack is empty: nothing is given (but the message still is).
        let empty = id == "minecraft:air";
        // Every target and its loaded level are checked before anything is given; each is admitted again at its own delivery.
        let mut plan = Vec::new();
        for &t in targets.iter().filter(|_| !empty) {
            // The player's UUID, which an item they could not hold is set to.
            let conn = match t {
                Target::Guest(conn) => Some(conn),
                _ => self.server.players.actor_conn(),
            };
            let uuid = match conn {
                Some(conn) => self
                    .command_guest(conn)
                    .map(|g| sunrise_sim::lan::playerdata::uuid_ints(g.uuid)),
                None => Some(self.common.level.ensure_player_uuid()),
            };
            // An acting player in another level than the command's (`execute in`) gets
            // what does not fit dropped, and the trigger's rewards, in their own.
            let dim = self.target_level(lp, t);
            if LevelId::loaded(lp, self, dim).is_none() {
                return Err(err("argument.dimension.invalid", &[&dim.id()]));
            }
            let key = match t {
                Target::Guest(conn) => self.record_of_conn(conn).map(|(key, _)| key),
                _ => Some(self.server.players.actor().unwrap_or(PlayerKey::CONSOLE)),
            };
            let Some(key) = key else {
                return Err(err("command.failed", &[]));
            };
            plan.push(GiveStep {
                target: t,
                uuid,
                key,
            });
        }
        let mut outcome = GiveOutcome::default();
        let mut delivered = Vec::new();
        for step in plan {
            let GiveStep { target, uuid, key } = step;
            let given = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.for_player_in_own_level(lp, target, |g, lp| {
                    let mut remaining = count;
                    while remaining > 0 {
                        let size = remaining.min(max_stack);
                        remaining -= size;
                        let rest = g.give_acting_stack(
                            lp,
                            ItemStack {
                                count: size as u32,
                                ..prototype.clone()
                            },
                            uuid,
                        );
                        debug_assert!(rest.is_none(), "the player's own level is in place");
                    }
                    // containerMenu.broadcastChanges: InventoryChangeTrigger
                    // (and its announcement) comes before the command's message.
                    if lp.common.pl.player.is_some() {
                        g.check_inventory_trigger(lp);
                    }
                })
            }));
            match given {
                Ok(Some(())) => {
                    outcome.completed.push(key);
                    delivered.push(target);
                }
                Ok(None) => log::warn!("/give skipped a target that is no longer reachable"),
                Err(payload) => {
                    outcome.faulted = Some(key);
                    log::error!(
                        "/give faulted after {} completed deliveries, faulted {:?}",
                        outcome.completed.len(),
                        outcome.faulted
                    );
                    std::panic::resume_unwind(payload);
                }
            }
        }
        if empty {
            delivered.clone_from(&targets);
        }
        let name = self.stack_display_name(&prototype);
        let message = if let [only] = delivered.as_slice() {
            Text::translate(
                "commands.give.success.single",
                &[
                    Text::literal(count.to_string()),
                    name,
                    self.target_name(lp, *only),
                ],
            )
        } else {
            Text::translate(
                "commands.give.success.multiple",
                &texts(&[
                    Text::literal(count.to_string()),
                    name,
                    Text::literal(delivered.len().to_string()),
                ]),
            )
        };
        self.feedback(lp, message);
        Ok(delivered.len() as i32)
    }
    /// `SayCommand.register`: resolve the source name and broadcast unsigned announcements.
    pub(in crate::game::server_side) fn cmd_say(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: &str,
        ctx: &Context,
    ) -> R<i32> {
        let raw = match ctx.get(if id == "me" { "action" } else { "message" }) {
            Some(Arg::Str(s)) => s.clone(),
            _ => String::new(),
        };
        match id {
            "say" | "me" => {
                let message = self.resolve_chat_message(lp, &raw);
                let name = self.source_display_name(lp);
                let sender = match self.source_entity(lp) {
                    Some(Target::Player) => self
                        .server
                        .players
                        .actor_uuid()
                        .unwrap_or_else(|| self.own_uuid(lp)),
                    Some(Target::Guest(conn)) => {
                        self.command_guest(conn).map_or(0, |guest| guest.uuid)
                    }
                    _ => 0,
                };
                if !self.lan_broadcast_command_chat(lp, sender, &name, id, &message, None) {
                    return Err(err("command.failed", &[]));
                }
                Ok(1)
            }
            _ => {
                let message = self.expand_selectors(lp, &raw);
                let name = self.source_display_name(lp);
                let targets = self.entities(lp, ctx, "targets", true)?;
                let count = targets.len() as i32;
                // ChatType.bind throws for a missing type before anything is sent.
                let incoming_type = match &self.server.lan {
                    Some(host) => {
                        let (Some(incoming), Some(_)) = (
                            host.hub.chat_type_id("msg_command_incoming"),
                            host.hub.chat_type_id("msg_command_outgoing"),
                        ) else {
                            return Err(err("command.failed", &[]));
                        };
                        Some(incoming)
                    }
                    None => None,
                };
                for target in targets {
                    let target_name = match target {
                        Target::Player => self.player_display_name(lp),
                        other => self.target_name(lp, other),
                    };
                    let out = Text::translate(
                        "commands.message.display.outgoing",
                        &[target_name, message.clone()],
                    )
                    .with_color(text::GRAY)
                    .italic();
                    // MsgCommand.sendMessage -> CommandSourceStack.sendChatMessage:
                    // a non-player source receives the decorated outgoing line via
                    // sendSystemMessage; a player source receives it as its own message.
                    self.command_system_message(lp, out);
                    let incoming = Text::translate(
                        "commands.message.display.incoming",
                        &[name.clone(), message.clone()],
                    )
                    .with_color(text::GRAY)
                    .italic();
                    let conn = match target {
                        Target::Guest(conn) => Some(conn),
                        Target::Player => self.server.players.actor_conn(),
                        _ => None,
                    };
                    if let Some(conn) = conn {
                        if self.server.players.actor_conn() == Some(conn)
                            && let Some(capture) = self.server.chat_capture.as_mut()
                        {
                            capture.push(incoming);
                        } else if let Some(host) = &self.server.lan
                            && let Some(t) = host.hub.guests.connection_index(conn)
                        {
                            // The target's copy is private chat with the incoming whisper
                            // type, shown only to players who show chat (`Hub::whisper`).
                            let bound = sunrise_protocol::packets::play::ChatTypeBound {
                                chat_type: incoming_type
                                    .expect("a hub's incoming type was checked above")
                                    .network_id() as i32,
                                name: sunrise_sim::lan::data::component_nbt(&name.component()),
                                target: None,
                            };
                            host.hub.send_disguised(
                                t,
                                sunrise_sim::lan::data::component_nbt(&message.component()),
                                bound,
                            );
                        }
                    } else if let Some(capture) = self.server.chat_capture.as_mut() {
                        capture.push(incoming);
                    }
                }
                Ok(count)
            }
        }
    }
    /// `CommandSourceStack.sendSystemMessage`: no success-feedback rule. Unlike `sendSuccess`
    /// and `sendFailure`, it addresses the executing player when there is one.
    pub(in crate::game) fn command_system_message(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        message: Text,
    ) {
        if self
            .server
            .command_source
            .as_ref()
            .is_some_and(|s| s.silent)
        {
            return;
        }
        if self.native_console_source() {
            let conn = match self.source_entity(lp) {
                Some(Target::Player) => self.server.players.actor_conn(),
                Some(Target::Guest(conn)) => Some(conn),
                _ => {
                    self.send_command_output(lp, CommandFeedback::System, message);
                    return;
                }
            };
            if let Some(conn) = conn {
                if let Some(host) = &self.server.lan {
                    host.hub.send_to(
                        conn,
                        &sunrise_gameplay_common::game::native_server::system_chat(&message),
                    );
                }
            } else {
                self.server_system_message(lp, message);
            }
            return;
        }
        self.send_command_output(lp, CommandFeedback::System, message);
    }
    /// `MessageArgument.resolveChatMessage`: only sources with entity selector permission
    /// resolve selectors. Other players' text remains literal.
    pub(in crate::game) fn resolve_chat_message(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        raw: &str,
    ) -> Text {
        if self.common.ui.registries.permission >= 2 {
            self.expand_selectors(lp, raw)
        } else {
            Text::literal(raw)
        }
    }
    pub(in crate::game::server_side) fn cmd_setblock(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let pos = self.block_pos_arg(lp, ctx, "pos")?;
        let Some(Arg::Block(b)) = ctx.get("block").cloned() else {
            return Ok(0);
        };
        let state = self.block_state(&b)?;
        // SetBlockCommand.setBlock: `ServerLevel.isDebug` fails it.
        if self.server.world_debug {
            return Err(err("commands.setblock.failed", &[]));
        }
        let current = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        if ctx.has("keep") && !self.common.res.facts().is_air(current) {
            return Err(err("commands.setblock.failed", &[]));
        }
        // SetBlockCommand.setBlock skips placement when destruction already
        // leaves an air state and the requested state is also air.
        let place_needed = if ctx.has("destroy") {
            self.destroy_block_dropping(lp, pos)?;
            let remaining = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
            !(self.common.res.facts().is_air(state) && self.common.res.facts().is_air(remaining))
        } else {
            true
        };
        if place_needed {
            let state = self.block_input_state(lp, pos, &b, state, ctx.has("strict"))?;
            // SetBlockCommand.setBlock reads the old state after a destroy.
            let old_state = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
            let placed = self.place_state(lp, pos, state, ctx.has("strict"), true)?;
            let loaded = match &b.nbt {
                Some(nbt) => self.load_block_entity_nbt(lp, pos, nbt),
                None => false,
            };
            if !placed && !loaded {
                return Err(err("commands.setblock.failed", &[]));
            }
            if !ctx.has("strict") {
                self.update_neighbours_on_block_set(lp, pos, old_state)?;
            }
        } else if !ctx.has("strict") {
            // ServerLevel.updateNeighboursOnBlockSet still runs when placing
            // air was unnecessary. The unchanged air has no analog output or
            // removal side effects, so only its neighbours need notification.
            let remaining = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
            self.with_level(lp, |b, level, ticks| {
                b.update_neighbors_at(
                    level,
                    ticks,
                    sunrise_core::position::BlockPos::new(pos[0], pos[1], pos[2]),
                    b.block(remaining),
                );
            });
            self.server_process_level_events(lp)
                .map_err(|e| CommandError::new(Text::literal(e.to_string())))?;
        }
        self.feedback(
            lp,
            Text::tr("commands.setblock.success", &[&pos[0], &pos[1], &pos[2]]),
        );
        Ok(1)
    }
    pub(in crate::game::server_side) fn cmd_setworldspawn(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        // SetWorldSpawnCommand: BlockPosArgument.getSpawnablePos, in the source's level.
        let pos = if ctx.get("pos").is_some() {
            self.spawnable_pos_arg(lp, ctx, "pos")?
        } else {
            let p = self.source_position(lp);
            [
                p[0].floor() as i32,
                p[1].floor() as i32,
                p[2].floor() as i32,
            ]
        };
        let rot = match ctx.get("rotation") {
            Some(Arg::Coords(c)) => c.rotation(self.source_rotation(lp)),
            _ => [0.0, 0.0],
        };
        let dimension = self
            .server
            .command_source
            .as_ref()
            .map_or(lp.common.lv.dim(), |s| s.dim());
        let [yaw, pitch] = self.set_world_spawn(lp, dimension, pos, rot);
        let args = [
            Text::literal(pos[0].to_string()),
            Text::literal(pos[1].to_string()),
            Text::literal(pos[2].to_string()),
            Text::literal(float_to_string(yaw)),
            Text::literal(float_to_string(pitch)),
            Text::literal(dimension.id()),
        ];
        self.feedback(lp, Text::translate("commands.setworldspawn.success", &args));
        Ok(1)
    }
    /// `SummonCommand.createEntity`: Peaceful admission uses the entity-type
    /// policy for both forms, independently of the mob category.
    pub fn cmd_summon(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let Some(Arg::Resource(kind)) = ctx.get("entity").cloned() else {
            return Ok(0);
        };
        // ResourceArgument.getSummonableEntityType.
        if matches!(
            kind.as_str(),
            "minecraft:player" | "minecraft:fishing_bobber"
        ) {
            return Err(err("entity.not_summonable", &[&kind]));
        }
        let pos = self
            .position_arg(lp, ctx, "pos")
            .unwrap_or(self.source_position(lp));
        Self::check_summon_bounds(pos)?;
        let mob_type = self.common.res.mob_types().get(&kind);
        if self.difficulty_id(lp) == 0 && mob_type.is_some_and(|t| !t.allowed_in_peaceful()) {
            return Err(err("commands.summon.failed.peaceful", &[]));
        }
        let short = kind.trim_start_matches("minecraft:").to_owned();
        if let Some(Arg::Str(nbt)) = ctx.get("nbt").cloned() {
            // With an NBT argument the entity is built from it, unfinalized.
            let before = self.spawned_mark(lp);
            let name = match self.summon_with_nbt(lp, &kind, pos, &nbt)? {
                Some(target) => self.target_name(lp, target),
                // Spawned as a kind no command target stands for (primed
                // TNT, falling blocks, projectiles): its type's name.
                None if self.spawned_mark(lp) != before => data::summon_type_name(&kind),
                None => return Err(err("commands.summon.failed", &[])),
            };
            self.feedback(lp, Text::translate("commands.summon.success", &[name]));
            return Ok(1);
        }
        let name;
        if kind == "minecraft:ender_dragon" || mob_type.is_some() {
            let joined = self
                .spawn_mob_spawned_joined(
                    lp,
                    &short,
                    pos,
                    sunrise_gameplay_common::game::creatures::SpawnSite::Finalizing(
                        sunrise_sim::mobs::spawn_rules::Reason::Command,
                    ),
                )
                .ok_or_else(|| err("commands.summon.failed.uuid", &[]))?;
            self.lan_add_joined_batch(lp, &joined.keys);
            name = self.target_name(lp, Target::Mob(joined.id));
        } else {
            match short.as_str() {
                "experience_orb" => {
                    // `EntityType`'s factory, `new ExperienceOrb(EntityType, Level)`,
                    // which only `snapTo`s: the position is kept, even in a block.
                    let id = commit_next_entity_id(&mut self.server.next_entity);
                    let uuid = sunrise_sim::save::insecure_uuid(
                        &mut sunrise_level::random_source::entity(),
                    );
                    let at = Vec3::new(pos[0], pos[1], pos[2]);
                    let orb = sunrise_sim::entities::ExperienceOrb::new(at, 0);
                    let base = sunrise_sim::store::base::EntityBase::new(
                        mod_api::EntityId::new(id)
                            .ok_or_else(|| err("commands.summon.failed.uuid", &[]))?,
                        mod_api::__private::entity_types::EXPERIENCE_ORB,
                        uuid,
                        at,
                        sunrise_sim::store::base::DEFAULT_MAX_AIR,
                    );
                    let bounds = orb.bounds_at(at);
                    let key = self.spawn_summoned_body(lp, base, bounds)?;
                    lp.common.lv.bodies.orbs.insert(key, orb);
                    // tryAddFreshEntityWithPassengers refused: ERROR_DUPLICATE_UUID.
                    if !self.native_joins_flush(lp, false, id) {
                        return Err(err("commands.summon.failed.uuid", &[]));
                    }
                    self.lan_add_joined(lp, key);
                    name = self.target_name(lp, Target::Orb(id));
                }
                "lightning_bolt" => {
                    let target = self
                        .summon_with_nbt(lp, &kind, pos, "{}")?
                        .ok_or_else(|| err("commands.summon.failed", &[]))?;
                    name = self.target_name(lp, target);
                }
                "end_crystal" => {
                    // EndCrystal's constructor takes an id from the entity
                    // counter, and the crystal is shown with its base.
                    let id = commit_next_entity_id(&mut self.server.next_entity);
                    let at = Vec3::new(pos[0], pos[1], pos[2]);
                    let (drawn, uuid) =
                        sunrise_gameplay_common::game::dragon_common::Crystal::own_draws();
                    let time = sunrise_gameplay_common::game::dragon_common::Crystal::start_time(
                        at,
                        drawn,
                        self.common.clock.still(),
                    );
                    let crystal = sunrise_gameplay_common::game::dragon_common::Crystal::new(
                        id, at, true, time,
                    );
                    let base = sunrise_sim::store::base::EntityBase::new(
                        mod_api::EntityId::new(id)
                            .ok_or_else(|| err("commands.summon.failed.uuid", &[]))?,
                        mod_api::__private::entity_types::END_CRYSTAL,
                        uuid,
                        at,
                        sunrise_sim::store::base::DEFAULT_MAX_AIR,
                    );
                    let key = self.spawn_summoned_body(lp, base, crystal.bounds())?;
                    lp.common.lv.bodies.crystals.insert(key, crystal);
                    // tryAddFreshEntityWithPassengers refused: ERROR_DUPLICATE_UUID.
                    if !self.native_joins_flush(lp, false, id) {
                        return Err(err("commands.summon.failed.uuid", &[]));
                    }
                    self.lan_add_joined(lp, key);
                    name = self.target_name(lp, Target::Crystal(id));
                }
                _ if super::minecarts::CartKind::from_id(&kind).is_some() => {
                    let cart_kind = super::minecarts::CartKind::from_id(&kind)
                        .unwrap_or(super::minecarts::CartKind::Rideable);
                    advance_entity_id_counter(&mut self.server.next_entity);
                    let id = self.server.next_entity;
                    let at = Vec3::new(pos[0], pos[1], pos[2]);
                    let mut cart = super::minecarts::Minecart::new(cart_kind, at);
                    // SummonCommand.createEntity loads even an empty compound, so a
                    // spawner minecart's BaseSpawner.load runs: SpawnPotentials becomes
                    // WeightedList.of(new SpawnData()).
                    if cart.spawner.is_some() {
                        use sunrise_sim::mobs::spawner::{Spawner, SpawnerExt};
                        let empty = sunrise_core::nbt::Tag::Compound(Default::default());
                        cart.spawner = Some(Box::new(Spawner::load(&empty)));
                    }
                    // `Entity.<init>` draws the UUID from the cart's own random.
                    let mut random = sunrise_level::random_source::fresh_entity_random();
                    let uuid = sunrise_sim::save::insecure_uuid(&mut random);
                    let base = sunrise_sim::store::base::EntityBase::new(
                        mod_api::EntityId::new(id)
                            .ok_or_else(|| err("commands.summon.failed.uuid", &[]))?,
                        sunrise_gameplay_common::game::minecarts::cart_key(cart_kind),
                        uuid,
                        at,
                        sunrise_sim::store::base::DEFAULT_MAX_AIR,
                    );
                    let cold = sunrise_sim::store::cold::ColdBase::with_random(random);
                    let key = self.admit_new_cart(lp, base, cold, cart);
                    if !self.native_joins_flush(lp, false, id) {
                        return Err(err("commands.summon.failed.uuid", &[]));
                    }
                    self.lan_add_joined(lp, key);
                    name = self.target_name(lp, Target::Cart(id));
                }
                // SummonCommand.createEntity: any other type from an empty compound.
                _ => {
                    let before = self.spawned_mark(lp);
                    name = match self.summon_with_nbt(lp, &kind, pos, "{}")? {
                        Some(target) => self.target_name(lp, target),
                        // Spawned as a kind no command target stands for
                        // (primed TNT, falling blocks, projectiles).
                        None if self.spawned_mark(lp) != before => data::summon_type_name(&kind),
                        None => return Err(err("commands.summon.failed", &[])),
                    };
                }
            }
        }
        self.feedback(lp, Text::translate("commands.summon.success", &[name]));
        Ok(1)
    }
    pub(in crate::game::server_side) fn cmd_teleport(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: &str,
        ctx: &Context,
    ) -> R<i32> {
        let targets = if id.starts_with("teleport.targets") {
            without_knots(self.entities(lp, ctx, "targets", false)?)?
        } else {
            vec![
                self.source_entity(lp)
                    .ok_or_else(|| err("permissions.requires.entity", &[]))?,
            ]
        };
        if id.ends_with("destination") {
            let dest = self.entities(lp, ctx, "destination", false)?[0];
            let (pos, level, rotation, destination_name) = self
                .in_target_level(lp, dest, |game, lp| {
                    (
                        game.target_position(lp, dest)
                            .unwrap_or(game.source_position(lp)),
                        game.target_level(lp, dest),
                        Some(game.target_rotation(lp, dest).map(wrap_degrees)),
                        game.target_name(lp, dest),
                    )
                })
                .ok_or_else(|| err("argument.entity.notfound.entity", &[]))?;
            let target_name = (targets.len() == 1).then(|| {
                self.in_target_level(lp, targets[0], |game, lp| game.target_name(lp, targets[0]))
                    .unwrap_or_else(Text::empty)
            });
            for &t in &targets {
                let Some(pos) = self.teleport_command_target(lp, t, level, pos) else {
                    continue;
                };
                if !self.teleport_across(lp, t, level, pos, rotation, true, TeleportMotion::Stop)? {
                    // TeleportCommand.teleportToEntity: the destination's angles,
                    // which the riders turn to as well.
                    self.teleport_to(lp, t, pos, rotation, true);
                    self.tp_lands(lp, t);
                }
            }
            let message = if targets.len() == 1 {
                Text::translate(
                    "commands.teleport.success.entity.single",
                    &[target_name.unwrap(), destination_name],
                )
            } else {
                Text::translate(
                    "commands.teleport.success.entity.multiple",
                    &[Text::literal(targets.len().to_string()), destination_name],
                )
            };
            self.feedback(lp, message);
            return Ok(targets.len() as i32);
        }
        let pos = self
            .position_arg(lp, ctx, "location")
            .unwrap_or(self.source_position(lp));
        if !(-30_000_000.0..30_000_000.0).contains(&pos[0])
            || !(-30_000_000.0..30_000_000.0).contains(&pos[2])
            || !(-20_000_000.0..20_000_000.0).contains(&pos[1])
        {
            return Err(err("commands.teleport.invalidPosition", &[]));
        }
        let relative = match ctx.get("location") {
            Some(Arg::Coords(Coordinates::World(coords))) => coords.each_ref().map(|c| c.relative),
            Some(Arg::Coords(Coordinates::Local(_))) => [true; 3],
            _ => [false; 3],
        };
        let rotation = match ctx.get("rotation") {
            Some(Arg::Coords(c @ Coordinates::World(axes))) => Some((
                c.rotation(self.source_rotation(lp)),
                [axes[0].relative, axes[1].relative],
            )),
            _ => None,
        };
        // facing: look from the new position at a location or entity.
        let facing = self.position_arg(lp, ctx, "facingLocation").or_else(|| {
            let Some(Arg::Entity(_)) = ctx.get("facingEntity") else {
                return None;
            };
            None
        });
        let mut facing_entity = None;
        let facing = match (facing, ctx.get("facingEntity")) {
            (Some(f), _) => Some(f),
            (None, Some(_)) => {
                let e = self.entities(lp, ctx, "facingEntity", false)?[0];
                // EntityAnchorArgument.Anchor.apply: the feet, or the eyes.
                let eyes = matches!(ctx.get("facingAnchor"), Some(Arg::Anchor(true)));
                facing_entity = Some((e, eyes));
                let eye_height = if eyes {
                    self.server_target_eye_height(lp, e)
                } else {
                    0.0
                };
                self.target_position(lp, e)
                    .map(|p| [p[0], p[1] + eye_height, p[2]])
            }
            _ => None,
        };
        // Entity.lookAt: from the source's anchor (the feet, unless `anchored
        // eyes`) on the teleported entity, so the eyes depend on the target.
        let anchored_eyes = self.server.command_source.as_ref().is_some_and(|s| s.eyes);
        let look_at =
            |this: &Self, lp: &crate::game::server_side::ServerTurn, t: Target, at: [f64; 3]| {
                let f = facing?;
                let eye = if anchored_eyes {
                    at[1] + this.server_target_eye_height(lp, t)
                } else {
                    at[1]
                };
                Some(world_cmds::look_at([at[0], eye, at[2]], f))
            };
        // A server's player in another level than the source's (`execute
        // in`, the console's Overworld) moves there (ServerPlayer.teleport
        // into another level), after the command.
        let teleport_level = self
            .server
            .command_source
            .as_ref()
            .and_then(|s| s.teleport_level);
        let source_level = match teleport_level {
            Some(level) => level.key.dim,
            None if self.source_entity(lp).is_none() => super::Dim::Overworld,
            None => lp.common.lv.dim(),
        };
        let target_name = (targets.len() == 1).then(|| {
            self.in_target_level(lp, targets[0], |game, lp| game.target_name(lp, targets[0]))
                .unwrap_or_else(Text::empty)
        });
        for &t in &targets {
            let Some(pos) = self.teleport_command_target(lp, t, source_level, pos) else {
                continue;
            };
            let looked = look_at(self, lp, t, pos);
            let turn_riders = looked.is_none();
            let rotation = looked.or_else(|| {
                let (angles, relative) = rotation?;
                let current = self
                    .in_target_level(lp, t, |game, lp| game.target_rotation(lp, t))
                    .unwrap_or([0.0, 0.0]);
                // performTeleport wraps relative deltas before calculateAbsolute
                // adds them back; wrapping the resolved pitch changes its clamp.
                Some(std::array::from_fn(|axis| {
                    if relative[axis] {
                        current[axis] + wrap_degrees(angles[axis] - current[axis])
                    } else {
                        wrap_degrees(angles[axis])
                    }
                }))
            });
            if self.teleport_across(
                lp,
                t,
                source_level,
                pos,
                rotation,
                turn_riders,
                TeleportMotion::Stop,
            )? {
                continue;
            }
            self.teleport_to_relative(lp, t, pos, rotation, relative, turn_riders);
            // LookAt.perform after a successful teleportTo.
            if let Some(f) = facing {
                self.send_player_look_at(lp, t, anchored_eyes, f, facing_entity);
            }
            self.tp_lands(lp, t);
        }
        let [x, y, z] = pos.map(|v| Text::literal(format_double(v)));
        let message = if targets.len() == 1 {
            Text::translate(
                "commands.teleport.success.location.single",
                &[target_name.unwrap(), x, y, z],
            )
        } else {
            Text::translate(
                "commands.teleport.success.location.multiple",
                &[Text::literal(targets.len().to_string()), x, y, z],
            )
        };
        self.feedback(lp, message);
        Ok(targets.len() as i32)
    }
    /// CommandSourceStack.sendFailure: red text.
    pub(in crate::game) fn command_failure(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        message: Text,
    ) {
        if self
            .server
            .command_source
            .as_ref()
            .is_some_and(|s| s.silent)
        {
            return;
        }
        if let Some(block) = self.server.command_source.as_ref().and_then(|s| s.block) {
            self.command_block_output(lp, block, |timestamp| {
                formatted_command_failure(message, Some(timestamp))
            });
            return;
        }
        if let Some(cart) = self.server.command_source.as_ref().and_then(|s| s.cart) {
            self.cart_command_output(lp, cart, |timestamp| {
                formatted_command_failure(message, Some(timestamp))
            });
            return;
        }
        self.send_command_output(
            lp,
            CommandFeedback::Failure,
            formatted_command_failure(message, None),
        );
    }
    pub(in crate::game::server_side) fn execute_command(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: &str,
        ctx: &Context,
    ) -> R<i32> {
        match id {
            "native_mod_command" => self.run_native_command(lp, ctx.clone()),
            "help" => self.cmd_help(lp, ctx),
            "gamemode" => self.cmd_gamemode(lp, ctx),
            "defaultgamemode" => {
                let Some(Arg::GameMode(m)) = ctx.get("gamemode") else {
                    return Ok(0);
                };
                self.set_default_game_mode(
                    lp,
                    match m {
                        sunrise_command::args::GameMode::Survival => 0,
                        sunrise_command::args::GameMode::Creative => 1,
                        sunrise_command::args::GameMode::Adventure => 2,
                        sunrise_command::args::GameMode::Spectator => 3,
                    },
                );
                self.feedback(
                    lp,
                    Text::translate(
                        "commands.defaultgamemode.success",
                        &[Text::translate(&format!("gameMode.{}", m.name()), &[])],
                    ),
                );
                Ok(0)
            }
            "give" => self.cmd_give(lp, ctx),
            "teleport.location"
            | "teleport.destination"
            | "teleport.targets.location"
            | "teleport.targets.destination" => self.cmd_teleport(lp, id, ctx),
            id if id.starts_with("time.") => self.cmd_time(lp, id, ctx),
            id if id.starts_with("raid.") => self.cmd_raid(lp, id, ctx),
            "weather" => self.cmd_weather(lp, ctx),
            "kill" => self.cmd_kill(lp, ctx),
            "summon" => self.cmd_summon(lp, ctx),
            "effect.give" => self.cmd_effect_give(lp, ctx),
            "effect.clear" => self.cmd_effect_clear(lp, ctx),
            "enchant" => self.cmd_enchant(lp, ctx),
            "tellraw" => self.cmd_tellraw(lp, ctx),
            "title" => self.cmd_title(lp, ctx),
            "setblock" => self.cmd_setblock(lp, ctx),
            "fill" => self.cmd_fill(lp, ctx),
            "clone" => self.cmd_clone(lp, ctx),
            "experience" => self.cmd_experience(lp, ctx),
            "advancement" => self.cmd_advancement(lp, ctx),
            "gamerule" => self.cmd_gamerule(lp, ctx),
            "difficulty" => self.cmd_difficulty(lp, ctx),
            "seed" => {
                let seed = self.common.level.seed.to_string();
                let value = Text::copyable(seed);
                self.feedback_unbroadcast(lp, Text::translate("commands.seed.success", &[value]));
                Ok(self.common.level.seed as i32)
            }
            "spawnpoint" => self.cmd_spawnpoint(lp, ctx),
            "setworldspawn" => self.cmd_setworldspawn(lp, ctx),
            "clear" => self.cmd_clear(lp, ctx),
            "item" => self.cmd_item(lp, ctx),
            "item.modify" => self.cmd_item_modify(lp, ctx),
            "spectate" => self.cmd_spectate(lp, ctx),
            id if id.starts_with("waypoint.") => self.cmd_waypoint(lp, id, ctx),
            id if id.starts_with("dialog.") => self.cmd_dialog(lp, id, ctx),
            id if id.starts_with("posteffect.") => self.cmd_posteffect(lp, id, ctx),
            "kick" => self.cmd_kick(lp, ctx),
            "op" | "deop" | "ban" | "pardon" => self.cmd_profiles(lp, id, ctx),
            "ban-ip" | "pardon-ip" => self.cmd_ip_bans(lp, id, ctx),
            id if id.starts_with("banlist") => self.cmd_banlist(lp, id),
            id if id.starts_with("whitelist.") => self.cmd_whitelist(lp, id, ctx),
            "setidletimeout" => self.cmd_setidle_timeout(lp, ctx),
            "stop" => self.cmd_stop(lp),
            "save-all" => self.cmd_save_all(lp),
            "save-off" | "save-on" => self.cmd_auto_save(lp, id == "save-on"),
            "transfer" => self.cmd_transfer(lp, ctx),
            "fetchprofile" => self.cmd_fetchprofile(lp, ctx),
            "publish" => self.cmd_publish(lp, ctx),
            "unpublish" => self.cmd_unpublish(lp),
            id if id.starts_with("modprofile.") => self.cmd_modprofile(lp, id),
            "debug" => self.cmd_debug(lp, ctx),
            "jfr" => self.cmd_jfr(lp, ctx),
            "version" => self.cmd_version(lp),
            id if id.starts_with("test.") => self.cmd_test(lp, id, ctx),
            "compute" => self.cmd_compute(lp, ctx),
            "place" => self.cmd_place(lp, ctx),
            "place.feature" | "place.jigsaw" | "place.structure" => {
                self.cmd_place_generated(lp, id, ctx)
            }
            "recipe.give" | "recipe.take" => self.cmd_recipe(lp, id, ctx),
            "damage" => self.cmd_damage(lp, ctx),
            "rotate" => self.cmd_rotate(lp, ctx),
            "swing" => self.cmd_swing(lp, ctx),
            "playsound" => self.cmd_playsound(lp, ctx),
            "stopsound" => self.cmd_stopsound(lp, ctx),
            "particle" => self.cmd_particle(lp, ctx),
            id if id.starts_with("attribute.") => {
                let result = self.cmd_attribute(lp, id, ctx);
                // AttributeInstance.setDirty: the entity reacts when it ticks.
                if result.is_ok()
                    && matches!(ctx.get("attribute"), Some(Arg::Resource(a)) if a == "minecraft:waypoint_transmit_range")
                    && !id.ends_with("get")
                    && let Ok(t) = self.entities(lp, ctx, "target", false)
                {
                    // Players already have a live attribute dirty callback.
                    if !matches!(t[0], Target::Player | Target::Guest(_)) {
                        self.server.cmds.0.waypoint_dirty.push(t[0]);
                    }
                }
                result
            }
            "ride.mount" | "ride.dismount" => self.cmd_ride(lp, id, ctx),
            "spreadplayers" => self.cmd_spreadplayers(lp, ctx),
            id if id.starts_with("forceload.") => self.cmd_forceload(lp, id, ctx),
            id if id.starts_with("pregen.") => self.cmd_pregen(lp, id, ctx),
            "fillbiome" => self.cmd_fillbiome(lp, ctx),
            id if id.starts_with("worldborder.") => self.cmd_worldborder(lp, id, ctx),
            id if id.starts_with("loot.") => self.cmd_loot(lp, id, ctx),
            "teammsg" => self.cmd_teammsg(lp, ctx),
            id if id.starts_with("stopwatch.") => self.cmd_stopwatch(lp, id, ctx),
            id if id.starts_with("tick.") => self.cmd_tick(lp, id, ctx),
            id if id.starts_with("random.") => self.cmd_random(lp, id, ctx),
            "function" => self.cmd_function(lp, ctx),
            "return.value" | "return.fail" => self.cmd_return(id, ctx),
            "schedule.function" | "schedule.clear" => self.cmd_schedule(lp, id, ctx),
            "reload" => self.cmd_reload(lp),
            id if id.starts_with("datapack.") => self.cmd_datapack(lp, id, ctx),
            id if id.starts_with("bossbar.") => self.cmd_bossbar(lp, id, ctx),
            id if id.starts_with("data.") => self.cmd_data(lp, id, ctx),
            id if id.starts_with("tag.") => self.cmd_tag(lp, id, ctx),
            id if id.starts_with("scoreboard.")
                || id.starts_with("team.")
                || id.starts_with("trigger") =>
            {
                self.cmd_scoreboard(lp, id, ctx)
            }
            "locate.structure" | "locate.biome" => self.cmd_locate(lp, id, ctx),
            "locate.poi" => self.cmd_locate_poi(lp, ctx),
            "warden_spawn_tracker.clear" | "warden_spawn_tracker.set" => {
                let level = Self::int(ctx, "warning_level");
                self.cmd_warden_spawn_tracker(lp, level);
                Ok(1)
            }
            "say" | "me" | "msg" => self.cmd_say(lp, id, ctx),
            "list" => self.cmd_list(lp, ctx),
            _ => Err(err("command.failed", &[])),
        }
    }
    /// `f` in a scope of the command's origin level (`source.origin`):
    /// where its command block or minecart is, whatever level `execute in` named.
    pub(in crate::game::server_side) fn in_origin_level<T>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> T,
    ) -> std::result::Result<T, NotEntered> {
        let Some(origin) = self.server.command_source.as_ref().map(|s| s.origin) else {
            return Ok(f(self, lp));
        };
        self.run_in_level(lp, origin, f)
    }
    pub(in crate::game) fn can_kill_target_in_level(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        t: Target,
    ) -> bool {
        if self.target_removed(lp, &t)
            || sunrise_gameplay_common::game::resident_memory::is_preparing_vehicle_removal(
                &lp.common.lv.store,
                &lp.common.lv.persist,
                &t,
            )
        {
            return false;
        }
        match t {
            Target::DragonPart(_) => false,
            Target::Player => lp
                .common
                .pl
                .player
                .as_ref()
                .is_some_and(|p| p.health.health() > 0.0),
            Target::Guest(conn) => self
                .command_guest_read(lp, conn)
                .is_some_and(|g| !g.body.death.dead),
            Target::Mob(id) => entity_key_of(&lp.common.lv.store, id)
                .and_then(|key| mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key))
                .is_some_and(|r| !r.base.is_removed() && r.synced.alive()),
            _ => self.target_position(lp, t).is_some(),
        }
    }
    pub fn kill_target_in_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
    ) -> bool {
        if !self.can_kill_target_in_level(lp, t) {
            return false;
        }
        // Entity.kill (BlockAttachedEntity.kill; ArmorStand's generic_kill hit,
        // which bypasses its invulnerability; a vehicle is no LivingEntity):
        // removed, then ENTITY_DIE by the entity itself. Mobs post theirs as
        // they die, the dragon on its own path, and EndCrystal.kill posts it
        // after onDestroyedBy. The source is captured before the removal: an
        // armor stand is living (wardens can't target it), and a dropped item
        // keeps its stack's ItemEntity.dampensVibrations.
        let died = (!matches!(
            t,
            Target::Player
                | Target::Guest(_)
                | Target::Mob(_)
                | Target::Crystal(_)
                | Target::Dragon(_)
        ))
        .then(|| self.target_position(lp, t))
        .flatten();
        let mut context = self
            .network_entity_id(lp, t)
            .map(|id| self.entity_event_context(lp, id as u32, None))
            .unwrap_or_default();
        context.living = matches!(t, Target::Stand(_));
        if let Target::Item(id) = t {
            context.dampens = body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.items, id)
                .is_some_and(|i| {
                    self.common
                        .res
                        .items()
                        .item_in_tag("minecraft:dampens_vibrations", &i.stack.item)
                });
        }
        // `Entity.kill` (and `EnderDragon.kill`, `ArmorStand.kill`,
        // `BlockAttachedEntity.kill`) removes the entity immediately with
        // `RemovalReason.KILLED`, so `ServerLevel.EntityCallbacks.onDestroyed`
        // runs `Scoreboard.entityRemoved` before `/kill` formats its reply.
        // Players are never removed from teams, and living mobs stay in the
        // level through `tickDeath`.
        let destroyed_score = (!matches!(
            t,
            Target::Player
                | Target::Guest(_)
                | Target::Mob(_)
                | Target::Knot(_)
                | Target::DragonPart(_)
        ))
        .then(|| {
            sunrise_gameplay_common::game::commands_common::target_id(t)
                .and_then(|id| self.entity_uuid_in_level(lp, id).map(|uuid| (id, uuid)))
        })
        .flatten();
        match t {
            Target::General(id) => {
                let Some(entity) = self.entity(lp, id) else {
                    return false;
                };
                self.remove_target_now(lp, entity, t);
            }
            Target::Guest(_) => {
                return self
                    .for_player(lp, t, |g, lp| g.kill_target_in_level(lp, Target::Player))
                    .unwrap_or(false);
            }
            Target::Player => {
                if lp
                    .common
                    .pl
                    .player
                    .as_mut()
                    .is_none_or(|p| p.set_health(0.0, false).is_err())
                {
                    return false;
                }
                lp.common.pl.death_cause = Some("death.attack.genericKill".into());
            }
            Target::Mob(id) => {
                let killed = entity_key_of(&lp.common.lv.store, id)
                    .and_then(|key| {
                        self.with_mob_turn(lp, key, |t| {
                            // LivingEntity.kill: a generic_kill hit of Float.MAX_VALUE, told by its death message.
                            let alive = t.synced.alive();
                            if alive {
                                let source = sunrise_sim::mobs::Damage::of(
                                    sunrise_sim::mobs::DamageKind::GenericKill,
                                );
                                t.mob.record_damage(t.base, source, f32::MAX);
                                t.mob.last_damage = Some((source, i64::from(t.base.tick_count)));
                            }
                            t.synced.set_health(0.0);
                            alive.then(|| (key, t.mob.clone(), t.base.is_removed()))
                        })
                    })
                    .flatten();
                // The hit runs LivingEntity.die before the command returns:
                // its ENTITY_DIE, loot and experience come now, not in the
                // next tick's deaths, which skip it (as a frog's bite does).
                let Some((_, m, _)) = killed
                    .filter(|(key, _, removed)| !*removed && self.latch_entity_died(lp, *key))
                else {
                    return false;
                };
                let Some(base) = mob_row(lp, id).map(|(_, base)| *base) else {
                    return false;
                };
                let Some(synced) = entity_key_of(&lp.common.lv.store, id)
                    .and_then(|key| lend_mob_synced(&lp.common.lv.store, key))
                else {
                    return false;
                };
                self.mob_die(lp, &m, &base, synced.read());
                if entity_key_of(&lp.common.lv.store, id)
                    .and_then(|key| mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key))
                    .is_some_and(|r| {
                        !r.base.is_removed() && (r.synced.alive() || r.mob.death_canceled)
                    })
                {
                    return false;
                }
            }
            Target::Item(id) => {
                #[cfg(feature = "state-digest")]
                let _reason = crate::game::state_transcript::override_departure_reason("killed");
                self.kill_body(lp, id);
            }
            // Entity.kill removes the orb.
            Target::Orb(id) => {
                #[cfg(feature = "state-digest")]
                if crate::game::state_transcript::is_recording()
                    && body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.orbs, id).is_some()
                {
                    crate::game::state_transcript::record_departure(
                        lp.common.lv.dim(),
                        id,
                        "minecraft:experience_orb",
                        Some("killed"),
                    );
                }
                self.kill_body(lp, id);
            }
            Target::Projectile(id) => self.remove_projectile(lp, id),
            Target::Stand(id) => {
                let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
                    return false;
                };
                if !self.remove_armor_stand_after(lp, key, |_, _lp| {}) {
                    return false;
                }
            }
            Target::Frame(id) => {
                // ItemFrame.onKilled.
                if let Some(frame) =
                    body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.item_frames, id).cloned()
                {
                    self.remove_framed_map(&frame, id);
                }
                #[cfg(feature = "state-digest")]
                if crate::game::state_transcript::is_recording()
                    && let Some(f) =
                        body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.item_frames, id)
                {
                    crate::game::state_transcript::record_departure(
                        lp.common.lv.dim(),
                        id,
                        f.kind(),
                        Some("killed"),
                    );
                }
                self.kill_body(lp, id);
            }
            Target::Painting(id) => {
                #[cfg(feature = "state-digest")]
                if crate::game::state_transcript::is_recording()
                    && body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.paintings, id).is_some()
                {
                    crate::game::state_transcript::record_departure(
                        lp.common.lv.dim(),
                        id,
                        "minecraft:painting",
                        Some("killed"),
                    );
                }
                self.kill_body(lp, id);
            }
            Target::Boat(_) | Target::Cart(_) => {
                if !self.kill_vehicle_object(lp, t) {
                    return false;
                }
            }
            Target::Other(id) => {
                if self
                    .with_destroying_vehicle(lp, t, |game, lp| {
                        #[cfg(feature = "state-digest")]
                        if crate::game::state_transcript::is_recording()
                            && let Some(o) =
                                body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.others, id)
                        {
                            crate::game::state_transcript::record_departure(
                                lp.common.lv.dim(),
                                id,
                                &o.kind,
                                Some("killed"),
                            );
                        }
                        game.kill_body(lp, id);
                        game.forget_entity(lp, id);
                    })
                    .is_none()
                {
                    return false;
                }
            }
            Target::Fangs(id) => {
                #[cfg(feature = "state-digest")]
                if crate::game::state_transcript::is_recording()
                    && body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.fangs, id).is_some()
                {
                    crate::game::state_transcript::record_departure(
                        lp.common.lv.dim(),
                        id,
                        "minecraft:evoker_fangs",
                        Some("killed"),
                    );
                }
                self.kill_body(lp, id);
            }
            Target::Crystal(id) => self.kill_crystal(lp, id),
            Target::Dragon(id) => self.kill_dragon(lp, id),
            Target::Tnt(id) => {
                if self.take_removed_tnt(lp, id).is_none() {
                    return false;
                }
            }
            Target::Cushion(id) => {
                if self.take_removed_cushion(lp, id).is_none() {
                    return false;
                }
            }
            Target::Falling(id) => {
                #[cfg(feature = "state-digest")]
                if crate::game::state_transcript::is_recording()
                    && body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.falling, id).is_some()
                {
                    crate::game::state_transcript::record_departure(
                        lp.common.lv.dim(),
                        id,
                        "minecraft:falling_block",
                        Some("killed"),
                    );
                }
                self.kill_body(lp, id);
            }
            Target::Rocket(id) => {
                #[cfg(feature = "state-digest")]
                if crate::game::state_transcript::is_recording()
                    && body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.rockets, id).is_some()
                {
                    crate::game::state_transcript::record_departure(
                        lp.common.lv.dim(),
                        id,
                        "minecraft:firework_rocket",
                        Some("killed"),
                    );
                }
                self.kill_body(lp, id);
            }
            Target::Trident(id) => {
                #[cfg(feature = "state-digest")]
                if crate::game::state_transcript::is_recording()
                    && body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.tridents, id).is_some()
                {
                    crate::game::state_transcript::record_departure(
                        lp.common.lv.dim(),
                        id,
                        "minecraft:trident",
                        Some("killed"),
                    );
                }
                self.kill_body(lp, id);
            }
            Target::Eye(id) => {
                #[cfg(feature = "state-digest")]
                if crate::game::state_transcript::is_recording()
                    && body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.eyes, id).is_some()
                {
                    crate::game::state_transcript::record_departure(
                        lp.common.lv.dim(),
                        id,
                        "minecraft:eye_of_ender",
                        Some("killed"),
                    );
                }
                self.kill_body(lp, id);
            }
            Target::Spawner(id) => self.remove_ominous_spawner(lp, id),
            Target::Cloud(id) => self.remove_breath_cloud(lp, id),
            Target::Bolt(id) => self.remove_bolt(lp, id),
            Target::Hook(id) => self.remove_fishing_hook(lp, id),
            Target::Knot(id) => {
                if !self.kill_natural_knot(lp, id) {
                    return false;
                }
            }
            // No command names a part, and `kill` on one would not stop its dragon.
            Target::DragonPart(_) => return false,
        }
        if let Some((id, uuid)) = destroyed_score {
            self.score_destroyed_entity_once(lp, id, uuid);
        }
        if let Some(at) = died {
            self.post_game_event(lp, "minecraft:entity_die", at, context);
        }
        self.native_leaves_flush(lp);
        true
    }
    /// The entities of the level in place a selector can find: one walk over
    /// the entity lists (a kind added there joins `@e` once it names its
    /// `Target`), then the kinds that are not on the walk. An
    /// unsorted selector lists them in that order.
    /// With only the `Entity::isAlive` ones when `alive_only`:
    /// `EntitySelectorParser` gives `@e` and `@n` that predicate, so a killed
    /// mob through its death animation, a stand or a dragon at no health is
    /// not among them.
    pub fn level_candidates(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        alive_only: bool,
    ) -> Vec<Target> {
        let (store, bodies) = (&lp.common.lv.store, &lp.common.lv.bodies);
        let mut candidates = Vec::new();
        selectable_mobs(&mut candidates, store, &bodies.mobs, alive_only);
        selectable_ids(
            &mut candidates,
            store,
            &bodies.items,
            alive_only,
            Target::Item,
        );
        selectable_ids(
            &mut candidates,
            store,
            &bodies.boats,
            alive_only,
            Target::Boat,
        );
        selectable_ids(
            &mut candidates,
            store,
            &bodies.carts,
            alive_only,
            Target::Cart,
        );
        selectable_ids(
            &mut candidates,
            store,
            &bodies.armor_stands,
            alive_only,
            Target::Stand,
        );
        selectable_ids(
            &mut candidates,
            store,
            &bodies.tnts,
            alive_only,
            Target::Tnt,
        );
        selectable_ids(
            &mut candidates,
            store,
            &bodies.falling,
            alive_only,
            Target::Falling,
        );
        selectable_ids(
            &mut candidates,
            store,
            &bodies.orbs,
            alive_only,
            Target::Orb,
        );
        selectable_ids(
            &mut candidates,
            store,
            &bodies.projectiles,
            alive_only,
            Target::Projectile,
        );
        selectable_ids(
            &mut candidates,
            store,
            &bodies.rockets,
            alive_only,
            Target::Rocket,
        );
        selectable_ids(
            &mut candidates,
            store,
            &bodies.tridents,
            alive_only,
            Target::Trident,
        );
        selectable_ids(
            &mut candidates,
            store,
            &bodies.general,
            alive_only,
            Target::General,
        );
        candidates.extend(column_ids(store, &bodies.item_frames, Target::Frame));
        candidates.extend(column_ids(store, &bodies.paintings, Target::Painting));
        candidates.extend(column_ids(store, &bodies.cushions, Target::Cushion));
        candidates.extend(column_ids(store, &bodies.others, Target::Other));
        candidates.extend(column_ids(store, &bodies.fangs, Target::Fangs));
        candidates.extend(column_ids(store, &bodies.eyes, Target::Eye));
        // End crystals and the dragon are entities of their own.
        candidates.extend(column_ids(store, &bodies.crystals, Target::Crystal));
        // EnderDragon.isAlive is its health's, through the dying flight too.
        candidates.extend(
            bodies
                .dragons
                .iter()
                .filter(|(_, d)| !alive_only || d.health > 0.0)
                .filter_map(|(key, _)| entity_id_of(store, key))
                .map(Target::Dragon),
        );
        candidates.extend(column_ids(store, &bodies.ominous_spawners, Target::Spawner));
        candidates.extend(column_ids(store, &bodies.clouds, Target::Cloud));
        candidates.extend(column_ids(store, &bodies.bolts, Target::Bolt));
        // The player in place keeps their hook across level swaps.
        let player_here = ServerState::side_resident_target_id(lp, self, Target::Player)
            .and_then(|id| ServerState::side_server_resident_entity(lp, self, id))
            .is_some_and(|resident| resident.dim.key() == lp.common.lv.dim().key());
        candidates.extend(
            lp.common
                .lv
                .bodies
                .hooks
                .iter()
                .filter_map(|(key, hook)| {
                    let caster = hook
                        .owner_ref
                        .as_ref()
                        .and_then(|owner| self.target_by_uuid(lp, owner.uuid()));
                    (player_here || caster != Some(Target::Player)).then_some(key)
                })
                .filter_map(|key| entity_id_of(&lp.common.lv.store, key))
                .map(Target::Hook),
        );
        candidates.extend(self.natural_knot_ids(lp).into_iter().map(Target::Knot));
        // `isRemoved` from a mod's call on, though the sweep has not taken it out.
        candidates.retain(|t| !self.target_removed(lp, t));
        candidates
    }
    /// `ServerLevel::getEntity`: whether the level in place still holds the
    /// entity a target names. Discard removes mobs from lookup immediately.
    pub(in crate::game) fn level_holds(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        t: Target,
    ) -> bool {
        let Some(id) = ServerState::side_resident_target_id(lp, self, t) else {
            return false;
        };
        match ServerState::side_server_resident_entity(lp, self, id) {
            Some(resident) if resident.dim.key() == lp.common.lv.dim().key() => {
                resident.target == t
                    || matches!(t, Target::Guest(conn) if self.server.players.actor_conn() == Some(conn) && resident.target == Target::Player)
            }
            _ => false,
        }
    }
    /// `MinecraftServer.sendSystemMessage`: a line in the server's log, as the
    /// console's replies are logged. Kept out of an RCON reply, which carries
    /// only the source's own output.
    pub(in crate::game::server_side) fn log_server_system_message(&self, line: &Text) {
        let message = format!("System chat: {}", line.plain());
        if self.common.is_dedicated_server() {
            super::dedicated::log_outside_rcon_reply(self.server.rcon_source, &message);
        } else {
            log::info!("{message}");
        }
    }
    /// `native_player_level_change` for a level that was `from` before an experience change.
    pub(in crate::game) fn native_player_level_changed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        from: i32,
    ) {
        let to = lp.common.pl.experience.level;
        if from != to
            && mod_api::__private::listened(mod_api::HookId::PlayerLevelChange)
            && let (Some(player), Some(name)) = (
                self.server.players.actor_uuid(),
                self.server.players.actor_name().map(str::to_owned),
            )
        {
            self.native_player_level_change(lp, player, &name, from, to);
        }
    }
    /// `ServerPlayer.lookAt`: besides turning the player, tell their client
    /// with a `ClientboundPlayerLookAtPacket` (`from` anchor, the point, and
    /// the entity with its anchor when the target is one). Only a connected
    /// player has a client to tell. The entity form is sent whenever the
    /// target is an entity with a network id (`LookAt.LookAtEntity.perform`);
    /// a player whose id is not known here (a guest's turn, with the host
    /// out of reach) falls back to the point, which a client takes the same
    /// unless the entity moves first.
    /// `Entity.getId` as the players' clients know it: a player's is the one the
    /// hub gave it, any other entity's is its own id.
    pub fn network_entity_id(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        t: Target,
    ) -> Option<i32> {
        let host = self.server.lan.as_ref();
        match t {
            Target::Player => {
                self.player_entity_id_by_connection(lp, self.server.players.actor_conn())
            }
            Target::Guest(conn) => host?.hub.guest(conn).map(|g| g.entity_id),
            other => other.non_player_entity_id(),
        }
    }
    /// Player.getDisplayName: the name (team-formatted), suggesting a
    /// `/tell`, showing the player on hover, inserting the name.
    pub(in crate::game) fn player_display_name(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Text {
        let name = self.acting_player_name(lp);
        if let Some(uuid) = self.server.players.actor_uuid() {
            return self.common.player_text(name, uuid);
        }
        let mut displayname = self.target_name(lp, Target::Player);
        sunrise_sim::lan::hub::native_player_name_format(
            &self.common.loop_context,
            &Text::literal(name),
            &mut displayname,
        );
        displayname
    }
    /// Runs `f` and reports the commands it ran as their source's
    /// `CommandResultCallback`s saw them, in the pair `execute store` stores:
    /// whether any succeeded (the rule of a command block, `run_as_game_master`:
    /// an `execute as @a run ...` forks and calls back once per fork) and the
    /// last callback's result. None when no command reached a callback (a
    /// syntax error, an unknown command, an `execute` forking to no target).
    pub fn recording_command_outcome<T>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> T,
    ) -> (T, Option<(bool, i32)>) {
        let outer = self.server.cmds.0.results.replace(Vec::new());
        let out = f(self, lp);
        let results = std::mem::replace(&mut self.server.cmds.0.results, outer).unwrap_or_default();
        let outcome = results
            .last()
            .map(|&(_, result)| (results.iter().any(|&(success, _)| success), result));
        (out, outcome)
    }
    /// LocalCoordinates use the anchored position; world coordinates the position.
    pub(in crate::game) fn resolve_coords(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        c: &Coordinates,
    ) -> [f64; 3] {
        let origin = match (c, &self.server.command_source) {
            (Coordinates::Local(_), Some(s)) => self.anchor_position(lp, s),
            _ => self.source_position(lp),
        };
        c.position(origin, self.source_rotation(lp))
    }
    /// Commands.performCommand for a line without its slash. A client mod's
    /// `command` hook is the caller's: this also runs on a server.
    pub fn run_command(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        command: &str,
    ) -> bool {
        #[cfg(test)]
        turn_probe(self, lp, TurnCut::Command);
        let d = self.common.ui.dispatcher.0.clone();
        let parse = d.parse(command, &self.common.ui.registries);
        let result = match parse.executable() {
            Err(e) => {
                self.syntax_failure(lp, &e, command);
                return false;
            }
            Ok((ctx, _)) => {
                let ctx = ctx.clone();
                let root = parse.context.clone();
                self.server.exec.0 = Default::default();
                self.run_chain(lp, &root, &ctx)
            }
        };
        let ok = result.is_ok();
        if let Err(e) = result {
            if e.input.is_some() {
                self.syntax_failure(lp, &e, command);
            } else {
                self.command_failure(lp, e.message);
            }
        }
        // InventoryChangeTrigger fires as slots change, not on the next tick.
        if lp.common.pl.player.is_some() {
            self.check_inventory_trigger(lp);
        }
        ok
    }
    /// `run_command` with its output suppressed
    /// (`CommandSourceStack.withSuppressedOutput`): the player's own source,
    /// rights and checks, no feedback and no failure in the chat.
    pub fn run_command_quietly(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        command: &str,
    ) -> bool {
        let quiet = execute::Source {
            silent: true,
            ..self.player_source(lp)
        };
        let outer = self.server.command_source.replace(quiet);
        let ok = self.run_command(lp, command);
        self.server.command_source = outer;
        ok
    }
    pub(in crate::game::server_side) fn send_player_look_at(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
        from_eyes: bool,
        target: [f64; 3],
        entity: Option<(Target, bool)>,
    ) {
        let packet = C::PlayerLookAt(play::PlayerLookAt {
            from: i32::from(from_eyes),
            target,
            entity: entity.and_then(|(e, eyes)| {
                Some(play::LookAtEntity {
                    id: self.network_entity_id(lp, e)?,
                    anchor: i32::from(eyes),
                })
            }),
        });
        match t {
            Target::Player if self.server.players.actor_conn().is_some() => {
                lp.pl.out.packets.push(packet)
            }
            Target::Guest(conn) => {
                if let Some(host) = self.server.lan.as_ref() {
                    host.hub.send_to(conn, &packet);
                }
            }
            _ => {}
        }
    }
    /// `CommandSourceStack.sendSuccess(message, broadcast)`, the success path of
    /// vanilla's commands and of mods' (`Commands::feedback`). A silent source
    /// sends nothing. The line goes to the origin when it accepts success: a
    /// player under `send_command_feedback`, the console and RCON always, a
    /// command block or minecart that tracks output under `send_command_feedback`;
    /// never to the `execute as` entity. Independently, with `broadcast`,
    /// `broadcastToAdmins` tells the other operators and the log.
    ///
    /// Runs with the executing level in place (`source.level`). A block or
    /// minecart origin is read in its own level (`source.origin`),
    /// which `execute in` does not move.
    pub(in crate::game) fn send_success(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        message: Text,
        broadcast: bool,
    ) {
        if self
            .server
            .command_source
            .as_ref()
            .is_some_and(|s| s.silent)
        {
            return;
        }
        let admins = broadcast.then(|| message.clone());
        let dropped = if let Some(block) = self.server.command_source.as_ref().and_then(|s| s.block)
        {
            self.in_origin_level(lp, |g, lp| g.command_block_success(lp, block, message))
        } else if let Some(cart) = self.server.command_source.as_ref().and_then(|s| s.cart) {
            self.in_origin_level(lp, |g, lp| g.cart_command_success(lp, cart, message))
        } else {
            if self.accepts_success() {
                self.send_command_output(lp, CommandFeedback::Success, message);
            }
            Ok(())
        };
        if let Err(why) = dropped {
            log::warn!("origin feedback dropped, the origin level cannot be entered: {why}");
        }
        if let Some(message) = admins {
            self.broadcast_to_admins(lp, message);
        }
    }
    pub fn set_game_mode(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut mode: GameMode,
    ) -> bool {
        if lp.common.pl.mode == mode {
            return false;
        }
        // A server player's change is heard by the mods first, who may keep or redirect it.
        if let Some(uuid) = self.server.players.actor_uuid() {
            let name = self.acting_player_name(lp).to_owned();
            let mut cancel = false;
            self.native_player_game_mode_changed(
                lp,
                uuid,
                &name,
                lp.common.pl.mode,
                &mut mode,
                &mut cancel,
            );
            if cancel || lp.common.pl.mode == mode {
                return false;
            }
        }
        self.set_mode(lp, mode);

        true
    }
    /// `CommandSource.shouldInformAdmins` of the command's origin: a player's
    /// always (`ServerPlayer`); a command block's or minecart's while it tracks
    /// output and `command_block_output` is on (`BaseCommandBlock`, which reads
    /// the block itself: looked up in its own level); the console's
    /// `broadcast-console-to-ops` (`DedicatedServer`) and RCON's
    /// `broadcast-rcon-to-ops` (`RconConsoleSource`).
    pub(in crate::game::server_side) fn should_inform_admins(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> bool {
        let origin = self
            .server
            .command_source
            .as_ref()
            .and_then(|s| s.block.map(Ok).or(s.cart.map(Err)));
        let Some(origin) = origin else {
            return self.server.console_broadcast.unwrap_or(true);
        };
        let tracks = self
            .in_origin_level(lp, |g, lp| match origin {
                Ok(pos) => g
                    .command_block(&lp.common, pos)
                    .is_some_and(|c| c.track_output),
                Err(id) => body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.carts, id)
                    .is_some_and(|c| {
                        c.kind == super::minecarts::CartKind::CommandBlock && c.command.track_output
                    }),
            })
            .unwrap_or_else(|why| {
                log::warn!("output tracking unread, the origin level cannot be entered: {why}");
                false
            });
        tracks
            && self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::COMMAND_BLOCK_OUTPUT)
    }
    pub(in crate::game) fn source_position(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> [f64; 3] {
        if let Some(s) = &self.server.command_source {
            return s.pos;
        }
        match lp.common.pl.player.as_ref() {
            Some(p) => [p.position.x, p.position.y, p.position.z],
            None => self.server_position(lp),
        }
    }
    pub(in crate::game) fn source_rotation(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> [f32; 2] {
        self.server
            .command_source
            .as_ref()
            .map_or([lp.common.pl.yaw, lp.common.pl.pitch], |s| s.rot)
    }
    /// What changes when an entity spawns, kinds that take their id only
    /// when first tracked (primed TNT, falling blocks, projectiles)
    /// included: a summon compares it before and after.
    pub(in crate::game::server_side) fn spawned_mark(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> (u32, usize) {
        let bodies = &lp.common.lv.bodies;
        (
            self.server.next_entity,
            bodies.tnts.len()
                + bodies.falling.len()
                + bodies.projectiles.len()
                + bodies.rockets.len()
                + bodies.tridents.len(),
        )
    }
    /// Spawns a summoned body's store row in the level in place; its body column entry follows.
    fn spawn_summoned_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        base: sunrise_sim::store::base::EntityBase,
        bounds: sunrise_core::geometry::Aabb,
    ) -> R<sunrise_sim::store::key::EntityKey> {
        let failed = || err("commands.summon.failed.uuid", &[]);
        let mut edit = self.edit_server_tx(lp);
        let key = edit
            .spawn(
                base,
                sunrise_sim::store::cold::ColdBase::new(),
                bounds,
                true,
            )
            .map_err(|_| failed())?;
        edit.commit().ok_or_else(failed)?;
        Ok(key)
    }
    /// `Entity.kill` of the body wire id `id` names: its store row leaves with `Killed`, then its body column entry.
    pub(in crate::game::server_side) fn kill_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
    ) -> bool {
        let Some(key) = entity_key_of(&lp.common.lv.store, id) else {
            return false;
        };
        let family = lp
            .common
            .lv
            .store
            .base(key)
            .and_then(|base| store_family(base.kind));
        let removed = self
            .edit_server(lp)
            .remove(key, sunrise_sim::store::base::RemovalReason::Killed)
            .is_some();
        if removed && let Some(family) = family {
            lp.common.lv.bodies.remove(family, key);
        }
        removed
    }
    /// The entries of a data pack tag of `registry`, nested tags expanded.
    pub(in crate::game) fn tag_entries(&self, registry: &str, tag: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut pending = vec![tag.to_owned()];
        let mut seen = sunrise_level::fast_hash::FxHashSet::default(); // LOOKUP
        while let Some(t) = pending.pop() {
            if !seen.insert(t.clone()) {
                continue;
            }
            let (ns, path) = t.split_once(':').unwrap_or(("minecraft", &t));
            let file = self
                .common
                .options
                .resources
                .join(format!("data/{ns}/tags/{registry}/{path}.json"));
            // The game's file and the world's packs' both count, entries
            // joined in resource-stack order; a pack file with `replace`
            // drops what the lower sources put in (`TagLoader.load`).
            let packed = self
                .server
                .fns
                .0
                .store
                .files
                .get(&format!("tags/{ns}:{registry}/{path}"))
                .into_iter()
                .flatten()
                .filter_map(|b| serde_json::from_slice::<serde_json::Value>(b).ok());
            let parsed = std::fs::read(file)
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                .into_iter()
                .chain(packed);
            let mut entries = Vec::new();
            for v in parsed {
                if v["replace"].as_bool() == Some(true) {
                    entries.clear();
                }
                entries.extend(v["values"].as_array().into_iter().flatten().cloned());
            }
            for e in &entries {
                let id = e.as_str().or_else(|| e["id"].as_str()).unwrap_or_default();
                match id.strip_prefix('#') {
                    Some(nested) => pending.push(nested.to_owned()),
                    None if !id.is_empty() => out.push(id.to_owned()),
                    None => {}
                }
            }
        }
        out
    }
    /// `t` teleported into another level than its own: an entity crosses at
    /// once (`teleport_target_across`), a server's player is queued to move
    /// after the command (ServerPlayer.teleport). False when `t` cannot
    /// change level or is already in `level`.
    pub fn teleport_across(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
        level: super::Dim,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
        turn_riders: bool,
        motion: TeleportMotion,
    ) -> R<bool> {
        let dest = match self.admit_level(
            lp,
            crate::game::server_side::admission::LevelChoice::argument(
                crate::game::server_side::admission::DimArg::command(
                    crate::game::server_side::admission::CommandText::new(level.id()),
                )
                .ok_or_else(|| err("argument.dimension.invalid", &[&level.id()]))?,
                crate::game::server_side::admission::ArgumentUse::Teleport,
            ),
        ) {
            Ok(id) => id,
            Err(error) => {
                log::error!("entity teleport into {}: {error}", level.id());
                return Err(err("command.failed", &[]));
            }
        };
        match self.teleport_target_across(
            lp,
            t,
            dest,
            pos,
            rotation,
            turn_riders,
            motion,
            crate::game::server_side::transfer::TransferCause::Command,
        ) {
            Ok(Some(moved)) => return Ok(moved),
            Ok(None) => {}
            Err(error) => {
                log::error!("entity teleport into {}: {error}", level.id());
                return Err(err("command.failed", &[]));
            }
        }
        let conn = match t {
            Target::Player => self.server.players.actor_conn(),
            Target::Guest(conn) => Some(conn),
            _ => None,
        };
        let at = self.target_level(lp, t);
        let Some(conn) = conn.filter(|_| at != level) else {
            return Ok(false);
        };
        // A fake player stays in its level. True: the teleport is taken, so no
        // same-level teleport stands in for it.
        if Some(conn) == self.server.players.actor_conn()
            && self.fake_blocks(lp, mod_api::FakeEffect::ChangeDimension)
        {
            return Ok(true);
        }
        // A canceled travel keeps the player where they are.
        if !self.server_player_travel_allowed(
            lp,
            conn,
            level,
            super::server_travel::TravelCause::Teleport,
        ) {
            return Ok(true);
        }
        let Some(actor) = self.lock_actor(conn) else {
            return Ok(false);
        };
        let Some(source) = super::levels::LevelId::loaded(lp, self, at) else {
            return Ok(false);
        };
        self.server
            .level_teleports
            .push(super::server_travel::LevelTeleport {
                actor,
                source,
                dest,
                at: pos,
                rotation,
                motion,
                vehicle: None,
            });
        Ok(true)
    }
    /// `Entity.teleportTo(level, x, y, z, relatives, yRot, xRot, ...)`, as
    /// `/tp` and `/spreadplayers` call it: its transition has no motion and no
    /// relative delta, so `teleportSetPosition` leaves the moving entity still.
    /// (An end gateway's or a vehicle's transition carries its motion.)
    pub(in crate::game) fn teleport_stops(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
    ) {
        let _ = self.in_target_level(lp, t, |g, lp| {
            if let Some(key) = target_id(t).and_then(|id| entity_key_of(&lp.common.lv.store, id)) {
                g.edit_actor(lp, key, |actor| actor.set_velocity(Vec3::ZERO));
            }
            // The dragon's flight builds on the motion it carries.
            let lv = &mut lp.common.lv;
            if let Target::Dragon(id) = t
                && let Some(d) = body_by_id_mut(&lv.store, &mut lv.bodies.dragons, id)
            {
                d.teleport_motion([false; 3]);
            }
        });
    }
    pub(in crate::game) fn teleport_to_relative(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
        relative: [bool; 3],
        turn_riders: bool,
    ) {
        // An entity in another level is teleported in the level that holds it.
        let _ = self.in_target_level(lp, t, |g, lp| {
            g.teleport_to_in_level(lp, t, pos, rotation, relative, turn_riders)
        });
    }
    /// `TeleportCommand.performTeleport` after a successful `teleportTo` in
    /// the target's own level: unless it is a fall-flying living entity, its
    /// vertical motion is zeroed and it is on the ground; a mob's navigation
    /// stops (`PathfinderMob`; the others hold no path). The players' own
    /// ground is their clients'.
    pub(in crate::game::server_side) fn tp_lands(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
    ) {
        // Player placement already handles motion and fall-flying ground state.
        if matches!(t, Target::Player | Target::Guest(_)) {
            return;
        }
        let _ = self.in_target_level(lp, t, |g, lp| {
            let lv = &mut lp.common.lv;
            if let Target::Mob(id) = t
                && let Some(key) = entity_key_of(&lv.store, id)
                && let Some(synced) = mob_synced_ref(&lv.store, key)
                && let Some(m) = lv.bodies.mobs.get_mut(key)
            {
                m.nav_stop();
                if synced.fall_flying() {
                    return;
                }
            }
            let Some(key) = target_id(t).and_then(|id| entity_key_of(&lp.common.lv.store, id))
            else {
                return;
            };
            g.edit_actor(lp, key, |actor| {
                let mut velocity = actor.base().velocity;
                velocity.y = 0.0;
                actor.set_velocity(velocity);
            });
            let Some(mut base) = lp.common.lv.store.base(key).copied() else {
                return;
            };
            let Some(family) = store_family(base.kind) else {
                return;
            };
            let items = match (&g.common.server_items, g.server.world_tables.0.as_ref()) {
                (Some(items), _) => &**items,
                (None, Some(tables)) => &tables.items,
                (None, None) => g.common.res.items(),
            };
            let binding = g.common.collision;
            let tags = &items.entity_type_tags;
            let lv = &mut lp.common.lv;
            let world = &lv.world;
            let bodies = &mut lv.bodies;
            let landed = sunrise_gameplay_common::level_body!(
                walked,
                get_mut,
                bodies,
                family,
                key,
                mob = mut(mob_synced_ref(&lv.store, key)
                    .zip(bodies.mobs.get_mut(key))
                    .map(|(synced, mob)| MobEntityMut { mob, synced })),
                e => landing(Some(e), &mut base, world, binding, tags)
            )
            .unwrap_or(false);
            // A mob's ground flag lives only on its base, so its retained-ground write must land there too.
            if landed || family == sunrise_sim::store::family::Family::Mob {
                g.edit_actor(lp, key, |actor| actor.set_on_ground(true));
            }
        });
    }
    /// `PlayerXpEvent.XpChange` for a `Player.giveExperiencePoints` of `amount`
    /// points: the amount to give, or `None` when a mod cancelled it.
    pub(in crate::game) fn xp_change(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        amount: i32,
    ) -> Option<i32> {
        if !mod_api::__private::listened(mod_api::HookId::PlayerXpChange) {
            return Some(amount);
        }
        let (Some(player), Some(name)) = (
            self.server.players.actor_uuid(),
            self.server.players.actor_name().map(str::to_owned),
        ) else {
            return Some(amount);
        };
        let (mut amount, mut cancel) = (amount, false);
        let player_entity_id = self
            .server
            .players
            .actor_entity()
            .map_or_else(|| self.own_entity_id(lp), |id| id as i32);
        self.native_player_xp_change(
            lp,
            player,
            player_entity_id,
            &name,
            &mut amount,
            &mut cancel,
        );
        (!cancel).then_some(amount)
    }
}

#[cfg(any(test, feature = "test-support"))]
#[path = "enchant_tests_server.rs"]
pub mod enchant_tests;

#[cfg(any(test, feature = "test-support"))]
#[path = "clone_writes_tests_server.rs"]
pub mod clone_writes_tests;

#[cfg(test)]
pub(in crate::game) mod forced_respawn_tests {
    use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

    #[test]
    #[ignore = "daily"]
    fn setworldspawn_reports_normalized_rotation() {
        use crate::game::native_entity_refs::tests::with_game;
        use std::sync::Arc;
        use sunrise_core::geometry::Vec3;
        use sunrise_game_data::text::Text;
        use sunrise_level::chunk::Chunk;
        use sunrise_sim::motion::PlayerMotion;

        with_game(|game| {
            game.with_turn(|game, lp| {
                let console_body =
                    Box::new(PlayerMotion::new(game.motion, Vec3::new(5.5, 64.0, 5.5)));
                game.with_console_body(lp, console_body, |game, lp| {
                    game.build_registries();
                    game.set_allow_commands(true);
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                    game.server.chat_capture = Some(Vec::new());

                    assert!(game.run_command(lp, "setworldspawn 5 64 5 270 120"));
                    assert_eq!(game.level.world_spawn_angle, [-90.0, 90.0]);
                    let expected = Text::translate(
                        "commands.setworldspawn.success",
                        &["5", "64", "5", "-90.0", "90.0", "minecraft:overworld"]
                            .map(Text::literal),
                    );
                    let lines = game.server.chat_capture.take().unwrap();
                    assert_eq!(lines.len(), 1);
                    assert_eq!(lines[0].plain(), expected.plain());
                })
            });
        });
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt1 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;

use crate::game::commands::{body_by_id, body_by_id_mut, entity_id_of, entity_key_of, target_id};
use crate::game::server_side::ServerState;
use crate::game::server_side::creatures_server::borrowed_tick::lend_mob_synced;
use crate::game::server_side::native_mob_refs::mob_row;
use sunrise_gameplay_common::game::native_entity_refs_common::store_family;
use sunrise_gameplay_common::game::side_ops::world::SideOps as _;
use sunrise_sim::store::base::EntityBase;

type LevelStore =
    sunrise_sim::store::entity_store::EntityStore<sunrise_sim::store::occupant::ServerOccupant>;

/// The targets `make` names for every live body of `column`.
fn column_ids<'a, T>(
    store: &'a LevelStore,
    column: &'a sunrise_sim::store::column::SlotColumn<T>,
    make: fn(u32) -> Target,
) -> impl Iterator<Item = Target> + 'a {
    column
        .iter()
        .filter_map(move |(key, _)| entity_id_of(store, key))
        .map(make)
}

/// `column`'s bodies a selector finds, only the `Entity::isAlive` ones when `alive_only`.
fn selectable_ids<T: super::entity::Entity>(
    out: &mut Vec<Target>,
    store: &LevelStore,
    column: &sunrise_sim::store::column::SlotColumn<T>,
    alive_only: bool,
    make: fn(u32) -> Target,
) {
    out.extend(
        column
            .iter()
            .filter(|(key, e)| {
                (!alive_only || e.is_alive())
                    && store
                        .base(*key)
                        .is_some_and(|base| e.selector_target(base).is_some())
            })
            .filter_map(|(key, _)| entity_id_of(store, key))
            .map(make),
    );
}

/// The mobs a selector finds, with `MobEntityMut`'s `selector_target` and `is_alive` read from the stored slots.
fn selectable_mobs(
    out: &mut Vec<Target>,
    store: &LevelStore,
    mobs: &sunrise_sim::store::column::SlotColumn<sunrise_sim::mobs::Mob>,
    alive_only: bool,
) {
    out.extend(
        mobs.iter()
            .filter(|(key, m)| {
                m.death_time == 0
                    && (!alive_only || mob_synced_ref(store, *key).is_some_and(MobSyncedRef::alive))
                    && store.base(*key).is_some_and(|base| !base.is_removed())
            })
            .filter_map(|(key, _)| entity_id_of(store, key))
            .map(Target::Mob),
    );
}

/// The landing check of `Entity.updateRetainedGround` on one body: true when no block holds it up in the air.
fn landing<T: super::entity::Entity>(
    body: Option<&mut T>,
    base: &mut EntityBase,
    world: &sunrise_level::world::World,
    binding: &sunrise_world::block_collision::BlockCollisionRegistry<'_>,
    tags: &sunrise_items::items::EntityTypeTags,
) -> bool {
    matches!(
        body.map(|e| e.update_retained_ground(base, world, binding, tags, true, None)),
        Some(Ok(false))
    )
}

#[cfg(test)]
mod persistent_component_tests {
    use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
    #[test]
    #[ignore = "daily"]
    fn native_persistent_components_are_available_to_give() {
        // Keep the process-wide component registry out of the rest of the shard (#7456).
        sunrise_gameplay_common::game::in_own_process(
            "game::server_side::commands_server::persistent_component_tests::native_persistent_components_are_available_to_give",
            native_persistent_components_are_available_to_give_case,
        );
    }

    fn native_persistent_components_are_available_to_give_case() {
        sunrise_protocol::item::custom::install(1000, vec!["example:marker".into()]).unwrap();
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let console_body = Box::new(sunrise_sim::motion::PlayerMotion::new(
                    game.motion,
                    sunrise_core::geometry::Vec3::ZERO,
                ));
                game.with_console_body(lp, console_body, |game, lp| {
                    game.build_registries();
                    game.build_registries();
                    game.ui.registries.permission = 4;
                    assert_eq!(
                        game.ui
                            .registries
                            .persistent_components
                            .iter()
                            .filter(|id| *id == "example:marker")
                            .count(),
                        1
                    );
                    let mut suggestions =
                        sunrise_command::SuggestionsBuilder::new("minecraft:apple[example:", 0);
                    sunrise_command::item::suggest_stack(&mut suggestions, &game.ui.registries);
                    assert!(
                        suggestions
                            .out
                            .iter()
                            .any(|entry| entry.text == "example:marker=")
                    );
                    assert!(
                        game.run_command(lp, "give @s minecraft:apple[example:marker={probe:1}]")
                    );
                    let item = lp
                        .common
                        .pl
                        .inventory
                        .iter()
                        .flatten()
                        .find(|item| &*item.item == "minecraft:apple")
                        .unwrap();
                    assert_eq!(
                        item.data().and_then(|data| data.other("example:marker")),
                        Some(&sunrise_core::nbt::Tag::compound([(
                            "probe",
                            sunrise_core::nbt::Tag::Int(1)
                        )]))
                    );
                    assert!(!game.run_command(
                        lp,
                        "give @s minecraft:apple[minecraft:creative_slot_lock={}]"
                    ));
                })
            });
        });
    }
}
