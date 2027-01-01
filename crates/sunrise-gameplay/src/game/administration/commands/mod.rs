//! Command execution (the `execute` side of each vanilla command class):
//! entity selectors resolved against the game, vanilla feedback and errors.
pub(in crate::game) mod admin;
pub(in crate::game) mod clone_payload;
pub mod compute;
pub mod data;
pub(in crate::game) mod difficulty;
pub(in crate::game) mod display_names;
#[allow(unused_imports)]
pub(in crate::game) use data::place_summoned;
pub(in crate::game) mod effects;
pub mod execute;
pub(in crate::game) mod extra;
pub(in crate::game) mod give;
pub(in crate::game) mod item_count;
pub mod items;
pub(in crate::game) mod misc;
pub(in crate::game) mod modprofile;
pub mod place;
pub(in crate::game) mod players;
pub(in crate::game) mod position_args;
pub(in crate::game) mod pregen;
pub(in crate::game) mod profiles;
pub(in crate::game) mod raid;
pub(in crate::game) mod selector_bounds;
pub(in crate::game) mod selectors;
pub mod terrain_cmds;
pub(in crate::game) mod test_locate;
pub(in crate::game) mod test_runs;
pub(in crate::game) mod text_commands;
pub mod world_cmds;

use super::Dim;
use crate::game::server_side::admission::{ArgumentUse, CommandText, DimArg, LevelChoice};
use crate::game::server_side::levels::LevelId;
use sunrise_command::{
    Arg, Context, Reader,
    args::{BlockInput, Coordinates, ItemInput, Selector},
    vanilla::DIFFICULTIES,
};
use sunrise_core::{
    fast_hash::FxHashMap, java_number::float_to_string, java_string::java_trim,
    random::RandomSource,
};
use sunrise_game_data::gamerules::{self, Value};
use sunrise_gameplay_common::game::api_values::block_edit::block_predicate_matches_state;
use sunrise_protocol::packets::play::{self, Clientbound as C};
use sunrise_sim::store::{
    base::BaseFlags, entity_store::SyncBits, key::EntityKey, occupant::ServerOccupant,
    owner::ServerTarget,
};
use sunrise_world::registry::BlockStateId;

#[allow(unused_imports)]
pub use sunrise_gameplay_common::game::commands_common::*;

/// `Entity.setRotation` of a teleport: a non-finite yaw or NaN pitch keeps the old angle, and the pitch clamps.
fn teleport_angles(old: [f32; 2], [yaw, pitch]: [f32; 2]) -> [f32; 2] {
    [
        if yaw.is_finite() { yaw } else { old[0] },
        (if pitch.is_nan() { old[1] } else { pitch }).clamp(-90.0, 90.0),
    ]
}

/// The angles `rotation` turns the base of `key` to, for the entities whose view angles live on the base.
fn base_angles(
    lp: &crate::game::server_side::ServerTurn,
    key: EntityKey,
    rotation: Option<[f32; 2]>,
) -> Option<[f32; 2]> {
    let base = lp.common.lv.store.base(key)?;
    rotation.map(|r| teleport_angles([base.yaw, base.pitch], r))
}

impl crate::game::ServerGame<'_> {
    pub(in crate::game::server_side) fn syntax_failure(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        e: &CommandError,
        command: &str,
    ) {
        self.command_failure(lp, e.message.clone());
        if let Some(context) =
            sunrise_gameplay_common::game::commands_common::format_syntax_failure_context(
                e, command,
            )
        {
            self.command_failure(lp, context);
        }
    }
    /// `sendSuccess(message, false)`: the source is told (when it takes
    /// success feedback), the operators are not.
    pub(in crate::game) fn feedback_unbroadcast(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        message: Text,
    ) {
        self.send_success(lp, message, false);
    }
    /// A vanilla command's success line: `sendSuccess(message, true)`, except the
    /// replies vanilla sends with `broadcast` false (`admin::QUIET`).
    pub(in crate::game) fn feedback(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        message: Text,
    ) {
        let broadcast = !message
            .translation_key()
            .is_some_and(|k| admin::QUIET.contains(&k));
        self.send_success(lp, message, broadcast);
    }
    /// MinecraftServer.createCommandSourceStack's position: the corner of
    /// the respawn block (`Vec3.atLowerCornerOf`).
    pub fn server_position(&self, lp: &crate::game::server_side::ServerTurn) -> [f64; 3] {
        lp.common.pl.spawn.map_or([0.0, 64.0, 0.0], |s| {
            [s.x.floor(), s.y.floor(), s.z.floor()]
        })
    }
    pub(in crate::game) fn coords(&self, ctx: &Context, name: &str) -> Option<Coordinates> {
        match ctx.get(name) {
            Some(Arg::Coords(c)) => Some(c.clone()),
            _ => None,
        }
    }
    pub(in crate::game::server_side) fn position_arg(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        ctx: &Context,
        name: &str,
    ) -> Option<[f64; 3]> {
        self.coords(ctx, name).map(|c| self.resolve_coords(lp, &c))
    }
    pub(in crate::game) fn int(ctx: &Context, name: &str) -> Option<i32> {
        match ctx.get(name) {
            Some(Arg::Int(v)) => Some(*v),
            _ => None,
        }
    }
    // ---- entities -------------------------------------------------------

    /// `type=`: every positive must match, no negative may match.
    pub(in crate::game) fn selector_types_match(&self, s: &Selector, ty: &str) -> bool {
        s.types.iter().all(|(want, neg)| {
            let matches = if let Some(tag) = want.strip_prefix('#') {
                self.entity_tag_matches(tag, ty)
            } else {
                want == ty
            };
            matches != *neg
        })
    }
    /// The candidates of the level in place that pass the selector
    /// (EntitySelector.getPredicate).
    pub fn select_in_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        candidates: Vec<Target>,
        s: &Selector,
        origin: [f64; 3],
    ) -> Vec<(Target, f64)> {
        let level = lp.common.pl.experience.level;
        // EntitySelector tests the type before any predicate. With no scores=
        // or team= (whose holders may be made as they are read), the rest of
        // the extra filter is a pure test of each candidate, so the ones of
        // another type leave first: `@e[type=marker,tag=…]` no longer reads
        // the tags of every falling block and item in the level.
        let candidates = if !s.types.is_empty() && s.scores.is_empty() && s.teams.is_empty() {
            candidates
                .into_iter()
                .filter(|&t| self.selector_types_match(s, &self.target_type(lp, t)))
                .collect()
        } else {
            candidates
        };
        let passing = self.selector_extra_filter(lp, &candidates, s);
        candidates
            .into_iter()
            .filter_map(|t| {
                let p = self.target_position(lp, t)?;
                let ty = self.target_type(lp, t);
                if !self.selector_types_match(s, &ty) {
                    return None;
                }
                if !s.include_entities
                    && !t.is_player()
                    && s.types.iter().all(|(w, n)| *n || w != &ty)
                    && s.kind != 'e'
                    && s.kind != 'n'
                {
                    return None;
                }
                for (name, neg) in &s.names {
                    let n = self.target_plain_name(lp, t);
                    if (n == *name) == *neg {
                        return None;
                    }
                }
                if !passing.contains(&t) {
                    return None;
                }
                let player = match t {
                    // ServerPlayer.gameMode: the real mode, not `creative`.
                    Target::Player => Some((level, lp.common.pl.mode.name())),
                    Target::Guest(conn) => self.guest_level_and_mode(conn),
                    _ => None,
                };
                if let Some((lo, hi)) = s.level
                    && player.is_none_or(|(level, _)| {
                        lo.is_some_and(|l| level < l) || hi.is_some_and(|h| level > h)
                    })
                {
                    return None;
                }
                for (mode, neg) in &s.gamemodes {
                    if player.is_none_or(|(_, current)| (current == mode) == *neg) {
                        return None;
                    }
                }
                let d2 = (p[0] - origin[0]).powi(2)
                    + (p[1] - origin[1]).powi(2)
                    + (p[2] - origin[2]).powi(2);
                if let Some((lo, hi)) = s.distance
                    && (lo.is_some_and(|l| d2 < l * l) || hi.is_some_and(|h| d2 > h * h))
                {
                    return None;
                }
                // x_rotation is the pitch, y_rotation the yaw (getXRot, getYRot).
                let [yaw, pitch] = self.target_rotation(lp, t);
                if let Some(range) = s.x_rotation
                    && !rotation_in(range, pitch)
                {
                    return None;
                }
                if let Some(range) = s.y_rotation
                    && !rotation_in(range, yaw)
                {
                    return None;
                }
                if s.delta.iter().any(Option::is_some) {
                    let d = s.delta.map(|v| v.unwrap_or(0.0));
                    if let Some(bounds) = self.selector_target_bounds(lp, t) {
                        if !selector_bounds::selector_box(origin, d).intersects(bounds) {
                            return None;
                        }
                    } else {
                        // Unmodeled boxes retain their previous point fallback.
                        for i in 0..3 {
                            let (a, b) = (
                                origin[i].min(origin[i] + d[i]),
                                origin[i].max(origin[i] + d[i]) + 1.0,
                            );
                            if p[i] < a || p[i] >= b {
                                return None;
                            }
                        }
                    }
                }
                Some((t, d2))
            })
            .collect()
    }
    /// `EntityLookup.getEntities`: insertion order for the joined families in
    /// unbounded arbitrary queries. Spatial queries keep their existing path;
    /// their section membership order is a separate traversal.
    /// With only the `Entity::isAlive` ones when `alive_only` (`@e` and `@n`).
    pub(in crate::game) fn global_selector_candidates(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        alive_only: bool,
    ) -> Vec<Target> {
        let original = self.level_candidates(lp, alive_only);
        let mut remaining = FxHashMap::<Target, usize>::default(); // LOOKUP: counts candidates
        let mut by_id = FxHashMap::<i32, Target>::default(); // LOOKUP: finds candidates by id
        for target in &original {
            *remaining.entry(*target).or_default() += 1;
            if let Some(id) = target.non_player_entity_id() {
                by_id.entry(id).or_insert(*target);
            }
        }
        let mut ordered = Vec::with_capacity(original.len());
        let store = &lp.common.lv.store;
        for occupant in store.tick_list().iter_live() {
            if let ServerOccupant::Entity(key) = occupant
                && let Some(base) = store.base(key)
                && let Some(&target) = by_id.get(&base.id.wire())
                && let Some(count) = remaining.get_mut(&target)
                && *count > 0
            {
                *count -= 1;
                ordered.push(target);
            }
        }
        for target in original {
            let count = remaining.get_mut(&target).expect("an original candidate");
            if *count > 0 {
                *count -= 1;
                ordered.push(target);
            }
        }
        ordered
    }

    /// `ServerLevel.getEntityOrPart` for a part: the `EnderDragonPart` of the
    /// level in place with this network id. `level_entity` does not find it,
    /// as `Level.getEntity` does not: no selector or command reaches a part.
    pub fn level_dragon_part(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<Target> {
        let part = Target::DragonPart(id);
        self.level_holds(lp, part).then_some(part)
    }
    /// The level that holds `t` now: an entity's, found through the server's directory, or a player's own.
    pub(in crate::game) fn resident_target_dimension(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        t: Target,
    ) -> Option<Dim> {
        let Some(id) = t.non_player_entity_id() else {
            return Some(self.target_level(lp, t));
        };
        let levels = &self.server.levels.0;
        let instance = match (crate::game::server_side::ServerAtRef { g: self, lp })
            .target(mod_api::EntityId::from_wire(id)?)?
        {
            ServerTarget::Entity(entry) => entry.level,
            ServerTarget::Part(alias) => alias.level,
        };
        Some(Dim::named(levels.lives().lifetime(instance)?.key.id()))
    }
    /// Stores the position, and the view angles when given, of the entity `key` names through the level's journal.
    fn teleport_store_pose(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        at: Vec3,
        angles: Option<[f32; 2]>,
    ) {
        let mut edit = self.edit_server(lp);
        let _ = edit.set_position(ServerOccupant::Entity(key), at);
        if let Some([yaw, pitch]) = angles
            && let Some((mut actor, _)) = edit.turn_view(key)
        {
            actor.set_rotation(yaw, pitch);
        }
    }
    /// Run `f` with the level that holds the entity a target names in place
    /// (the entity ids are unique across the loaded levels) and put the
    /// level back afterwards. `f` does not run when no level holds the
    /// entity.
    pub fn in_target_level<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> R,
    ) -> Option<R> {
        let dim = self.resident_target_dimension(lp, t)?;
        let id = LevelId::loaded(lp, self, dim)?;
        self.run_in_level(lp, id, f).ok()
    }
    /// EntityArgument.getEntities / getPlayers / getEntity / getPlayer.
    pub(in crate::game) fn entities(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
        name: &str,
        players: bool,
    ) -> R<Vec<Target>> {
        let Some(Arg::Entity(s)) = ctx.get(name).cloned() else {
            return Ok(vec![self.implied_player(lp)]);
        };
        self.resolve_entity_argument(lp, &s, players)
    }
    /// Resolve an already parsed entity argument against the current command source.
    pub(in crate::game) fn resolve_entity_argument(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        selector: &Selector,
        players: bool,
    ) -> R<Vec<Target>> {
        let found: Vec<Target> = self
            .select(lp, selector)
            .into_iter()
            .filter(|t| !players || t.is_player())
            .collect();
        if found.is_empty() {
            return Err(err(
                if players {
                    "argument.entity.notfound.player"
                } else {
                    "argument.entity.notfound.entity"
                },
                &[],
            ));
        }
        Ok(found)
    }
    // ---- dispatch -------------------------------------------------------

    pub(in crate::game::server_side) fn cmd_help(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let d = self.common.ui.dispatcher.0.clone();
        let level = self.common.ui.registries.permission;
        match ctx.get("command") {
            None => {
                let usage = d.smart_usage(0, level);
                let n = usage.len() as i32;
                for (_, line) in usage {
                    self.feedback_unbroadcast(lp, Text::literal(format!("/{line}")));
                }
                Ok(n)
            }
            Some(Arg::Str(command)) => {
                let parse = d.parse(command, &self.common.ui.registries);
                if parse.context.nodes.is_empty() {
                    return Err(err("commands.help.failed", &[]));
                }
                let last = parse.context.nodes.last().map(|n| n.0).unwrap_or(0);
                let usage = d.smart_usage(last, level);
                let prefix = &command[..parse.context.range.1.min(command.len())];
                for (_, line) in &usage {
                    self.feedback_unbroadcast(lp, Text::literal(format!("/{prefix} {line}")));
                }
                if usage.is_empty() {
                    self.feedback_unbroadcast(lp, Text::literal(format!("/{prefix}")));
                }
                Ok(usage.len().max(1) as i32)
            }
            _ => Ok(0),
        }
    }
    pub(in crate::game::server_side) fn cmd_gamemode(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let Some(Arg::GameMode(mode)) = ctx.get("gamemode").cloned() else {
            return Ok(0);
        };
        let targets = if ctx.get("target").is_some() {
            self.entities(lp, ctx, "target", true)?
        } else {
            vec![self.implied_player(lp)]
        };
        let mut count = 0;
        for t in targets {
            let mode_name = Text::translate(&format!("gameMode.{}", mode.name()), &[]);
            // GameModeCommand.logGamemodeChange: the source's own entity.
            let own = self.source_entity(lp) == Some(t);
            let told = !own
                && self
                    .common
                    .ui
                    .rules
                    .bool_at(sunrise_game_data::gamerules::vanilla::SEND_COMMAND_FEEDBACK);
            let changed = self.for_player(lp, t, |g, lp| {
                if !g.set_game_mode(lp, mode) {
                    return false;
                }
                if told {
                    g.server_system_message(
                        lp,
                        Text::translate("gameMode.changed", std::slice::from_ref(&mode_name)),
                    );
                }
                true
            });
            if changed != Some(true) {
                continue;
            }
            count += 1;
            if own {
                self.feedback(
                    lp,
                    Text::translate("commands.gamemode.success.self", &[mode_name]),
                );
            } else {
                self.feedback(
                    lp,
                    Text::translate(
                        "commands.gamemode.success.other",
                        &[self.target_name(lp, t), mode_name],
                    ),
                );
            }
        }
        Ok(count)
    }
    pub fn teleport_to(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
        turn_riders: bool,
    ) {
        self.teleport_to_relative(lp, t, pos, rotation, [false; 3], turn_riders);
    }
    pub fn teleport_to_in_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
        relative: [bool; 3],
        turn_riders: bool,
    ) {
        let from = self.place_teleport_filed(lp, t, pos, rotation, relative, turn_riders);
        if let (Some(entity), Some(to)) =
            (self.network_entity_id(lp, t), self.target_position(lp, t))
            && let (true, Some(from)) = (self.common.options.dedicated.is_some(), from)
        {
            self.native_entity_teleport(lp, lp.common.lv.dim().id(), entity as u32, from, to);
        }
    }

    /// `ServerPlayer.teleport` via `ServerGamePacketListenerImpl.teleport`: place the acting
    /// player's body and send the teleport at the end of the guest turn. Returns its old feet
    /// position, without adding command-only chunk holds or notifications.
    pub(in crate::game) fn place_player_teleport_in_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        at: Vec3,
        rotation: Option<[f32; 2]>,
        relative: [bool; 3],
    ) -> Option<[f64; 3]> {
        self.stop_riding(lp);
        let from = lp.common.pl.player.as_mut().map(|p| {
            let from = [p.position.x, p.position.y, p.position.z];
            p.position = at;
            p.velocity = teleport_velocity(p.velocity, relative, p.fall_flying);
            p.queue_teleport(relative);
            from
        });
        self.common.previous_position = at;
        if let Some([yaw, pitch]) = rotation {
            if yaw.is_finite() {
                lp.common.pl.yaw = yaw;
            }
            if !pitch.is_nan() {
                // PositionMoveRotation.calculateAbsolute clamps pitch before setXRot.
                lp.common.pl.pitch = pitch.clamp(-90.0, 90.0);
            }
        }
        from
    }

    /// `Entity.teleportSameDimension`: shared entity/passenger placement.
    /// Returns its old position for the command caller's completion notification.
    pub(in crate::game) fn place_teleport_in_level(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
        pos: [f64; 3],
        rotation: Option<[f32; 2]>,
        relative: [bool; 3],
        turn_riders: bool,
    ) -> Option<[f64; 3]> {
        let from = self.target_position(lp, t);
        let v = Vec3::new(pos[0], pos[1], pos[2]);
        // The riders turn from the unclamped angles (calculatePassengerTransition
        // adds their offset to the transition's, each rider's own setXRot clamps).
        let requested = rotation;
        // Entity.teleportSameDimension teleports the riders before their vehicle.
        let riding =
            self.teleport_tree_in_level(lp, t, v, relative, requested.filter(|_| turn_riders));
        // PositionMoveRotation.calculateAbsolute clamps pitch before setXRot.
        let rotation = if matches!(t, Target::Player | Target::Guest(_)) {
            requested // Player placement applies the clamp itself.
        } else {
            requested.map(|[yaw, pitch]| [yaw, pitch.clamp(-90.0, 90.0)])
        };
        match t {
            Target::General(id) => {
                if let Some(entity) = self.entity(lp, id) {
                    self.entity_stop_riding(lp, entity);
                }
                if let Some(key) = entity_key_of(&lp.common.lv.store, id)
                    && let Some(row) = lp.common.lv.bodies.general.get_mut(key)
                {
                    row.previous = v;
                    row.on_ground = true;
                    if let Some([yaw, pitch]) = rotation {
                        if yaw.is_finite() {
                            row.rotation[0] = yaw;
                        }
                        if !pitch.is_nan() {
                            row.rotation[1] = entity_pitch(pitch);
                        }
                    }
                    row.previous_rotation = row.rotation;
                    let angles = rotation.map(|_| row.rotation);
                    self.teleport_store_pose(lp, key, v, angles);
                }
            }
            Target::Guest(_) => {
                self.for_player(lp, t, |g, lp| {
                    g.teleport_to_relative(lp, Target::Player, pos, rotation, relative, turn_riders)
                });
            }
            Target::Player => {
                let from = self.place_player_teleport_in_level(lp, v, rotation, relative);
                // A server's player teleported within their level is placed
                // there at once: the arrival they were waiting for elsewhere
                // in it (whose chunks lose their tickets) is abandoned.
                if let Some(conn) = self.server.players.actor_conn() {
                    self.hold_for_chunks(lp, conn, v);
                }
                // TeleportCommand.performTeleport grounds a player unless they're gliding.
                if let Some(p) = lp.common.pl.player.as_mut()
                    && !p.fall_flying
                {
                    p.ground.on_ground = true;
                }
                // A server player's teleport is told to the mods once their
                // move is in the hub (the put-back at the end of `guest_turn`).
                if let (Some(conn), Some(uuid), Some(name), Some(from)) = (
                    self.server.players.actor_conn(),
                    self.server.players.actor_uuid(),
                    self.server.players.actor_name().map(str::to_owned),
                    from,
                ) {
                    self.server
                        .teleport_notes
                        .push(super::server_travel::TeleportNote {
                            conn,
                            uuid,
                            name,
                            from,
                            to: pos,
                            dimension: lp.common.lv.dim().id().to_owned(),
                        });
                }
            }
            Target::Mob(id) => {
                // Entity.teleport stops the ride first.
                self.dismount_mob(lp, id);
                if let Some(key) = entity_key_of(&lp.common.lv.store, id)
                    && let Some(mut base) = lp.common.lv.store.base(key).copied()
                    && let Some(m) = lp.common.lv.bodies.mobs.get_mut(key)
                {
                    let fall_flying = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                        .is_some_and(|s| s.fall_flying());
                    m.ai.nav.stop();
                    base.velocity = teleport_velocity(base.velocity, relative, fall_flying);
                    if !fall_flying {
                        base.flags.set(BaseFlags::ON_GROUND, true);
                    }
                    sunrise_sim::mobs::living::teleports::teleport_set_position(m, &mut base, v);
                    if let Some([yaw, pitch]) = rotation {
                        if yaw.is_finite() {
                            base.yaw = yaw;
                            m.body_yaw = yaw;
                            m.head_yaw = yaw;
                        }
                        if !pitch.is_nan() {
                            base.pitch = entity_pitch(pitch);
                        }
                        let mut old = m.server_old();
                        old.yaw = base.yaw;
                        old.pitch = base.pitch;
                        m.set_server_old(old);
                    }
                    self.commit_base(lp, key, &base);
                    self.edit_server(lp).request_sync(key, SyncBits::NEEDS);
                }
            }
            Target::Item(id) => {
                if let Some(key) = entity_key_of(&lp.common.lv.store, id)
                    && let Some(i) = lp.common.lv.bodies.items.get_mut(key)
                {
                    i.previous = v;
                    i.ground.on_ground = true;
                    let angles = base_angles(lp, key, rotation);
                    self.teleport_store_pose(lp, key, v, angles);
                }
            }
            Target::Orb(id) => {
                if let Some(key) = entity_key_of(&lp.common.lv.store, id)
                    && let Some(o) = lp.common.lv.bodies.orbs.get_mut(key)
                {
                    o.previous = v;
                    o.ground.on_ground = true;
                    let angles = base_angles(lp, key, rotation);
                    self.teleport_store_pose(lp, key, v, angles);
                }
            }
            Target::Projectile(id) => {
                if let Some(key) = entity_key_of(&lp.common.lv.store, id)
                    && let Some(a) = lp.common.lv.bodies.projectiles.get_mut(key)
                {
                    a.previous = v;
                    a.ground.on_ground = true;
                    let angles = rotation.map(|r| {
                        let [yaw, pitch] = teleport_angles([a.yaw, a.pitch], r);
                        (a.yaw, a.pitch, a.previous_yaw, a.previous_pitch) =
                            (yaw, pitch, yaw, pitch);
                        [yaw, pitch]
                    });
                    self.teleport_store_pose(lp, key, v, angles);
                }
            }
            Target::Stand(id) => {
                if let Some(actor) = self.mint_wire_actor(lp, id) {
                    let _ = self.stop_riding_actor(lp, actor, true);
                }
                if let Some(key) = entity_key_of(&lp.common.lv.store, id)
                    && let Some(base) = lp.common.lv.store.base(key).copied()
                    && let Some(a) = lp.common.lv.bodies.armor_stands.get_mut(key)
                {
                    a.previous = v;
                    a.ground.on_ground = true;
                    let current = [base.yaw, base.pitch];
                    let [yaw, pitch] = teleport_angles(current, rotation.unwrap_or(current));
                    a.head_yaw = yaw;
                    a.previous_head_yaw = yaw;
                    a.body_yaw = yaw;
                    a.previous_body_yaw = yaw;
                    a.previous_yaw = yaw;
                    a.previous_pitch = pitch;
                    self.teleport_store_pose(lp, key, v, Some([yaw, pitch]));
                }
            }
            Target::Boat(id) => {
                if let Some(key) = entity_key_of(&lp.common.lv.store, id)
                    && let Some(b) = lp.common.lv.bodies.boats.get_mut(key)
                {
                    b.previous = v;
                    b.ground.on_ground = true;
                    // teleportSetPosition: clearMovementThisTick.
                    b.recorded_moves.clear();
                    let angles = rotation.map(|r| {
                        let [yaw, pitch] = teleport_angles([b.yaw, b.pitch], r);
                        (b.yaw, b.pitch, b.previous_yaw) = (yaw, pitch, yaw);
                        [yaw, pitch]
                    });
                    self.teleport_store_pose(lp, key, v, angles);
                }
            }
            Target::Cart(id) => {
                if let Some(key) = entity_key_of(&lp.common.lv.store, id)
                    && let Some(c) = lp.common.lv.bodies.carts.get_mut(key)
                {
                    c.previous = v;
                    c.ground.on_ground = true;
                    // teleportSetPosition: clearMovementThisTick.
                    c.recorded_moves.clear();
                    let angles = rotation.map(|r| {
                        let [yaw, pitch] = teleport_angles([c.yaw, c.pitch], r);
                        (c.yaw, c.pitch, c.previous_yaw, c.previous_pitch) =
                            (yaw, pitch, yaw, pitch);
                        [yaw, pitch]
                    });
                    self.teleport_store_pose(lp, key, v, angles);
                }
            }
            Target::Fangs(id) => {
                if let Some(key) = entity_key_of(&lp.common.lv.store, id)
                    && lp.common.lv.bodies.fangs.contains(key)
                {
                    let angles = rotation
                        .filter(|r| r[0].is_finite())
                        .and_then(|[yaw, _]| Some([yaw, lp.common.lv.store.base(key)?.pitch]));
                    self.teleport_store_pose(lp, key, v, angles);
                }
            }
            Target::Other(id) => {
                if let Some(key) = entity_key_of(&lp.common.lv.store, id)
                    && let Some(o) = lp.common.lv.bodies.others.get_mut(key)
                {
                    o.position = v;
                    if let Some([yaw, pitch]) = rotation {
                        if yaw.is_finite() {
                            o.yaw = yaw;
                        }
                        if !pitch.is_nan() {
                            o.pitch = entity_pitch(pitch);
                        }
                    }
                    let angles = rotation.map(|_| [o.yaw, o.pitch]);
                    self.teleport_store_pose(lp, key, v, angles);
                }
            }
            Target::Crystal(id) => {
                if let Some(key) = entity_key_of(&lp.common.lv.store, id)
                    && let Some(c) = lp.common.lv.bodies.crystals.get_mut(key)
                {
                    (c.position, c.fall.0) = (v, true); // performTeleport: setOnGround(true)
                    c.previous = v;
                    self.teleport_store_pose(lp, key, v, None);
                }
            }
            Target::Dragon(id) => {
                if let Some(key) = entity_key_of(&lp.common.lv.store, id)
                    && let Some(d) = lp.common.lv.bodies.dragons.get_mut(key)
                {
                    d.position = v;
                    d.previous = v;
                    self.teleport_store_pose(lp, key, v, None);
                }
            }
            Target::Tnt(id) => {
                if let Some(key) = entity_key_of(&lp.common.lv.store, id)
                    && let Some(tnt) = lp.common.lv.bodies.tnts.get_mut(key)
                {
                    // `PrimedTnt.teleport` includes same-level command teleports.
                    tnt.used_portal = true;
                    tnt.previous = v;
                    tnt.ground.on_ground = true;
                    let angles = rotation.map(|r| {
                        tnt.rotation = teleport_angles(tnt.rotation, r);
                        tnt.rotation
                    });
                    self.teleport_store_pose(lp, key, v, angles);
                }
            }
            Target::Cushion(id) => {
                // BlockAttachedEntity.setPos: the block it rests on follows the position.
                if let Some(key) = entity_key_of(&lp.common.lv.store, id)
                    && let Some(c) = lp.common.lv.bodies.cushions.get_mut(key)
                {
                    c.pos = [v.x.floor() as i32, v.y.floor() as i32, v.z.floor() as i32];
                    if let Some(r) = rotation {
                        c.yaw = r[0];
                    }
                    let yaw = c.yaw;
                    let angles =
                        rotation.and_then(|_| Some([yaw, lp.common.lv.store.base(key)?.pitch]));
                    self.teleport_store_pose(lp, key, v, angles);
                }
            }
            Target::Falling(id) => {
                if let Some(key) = entity_key_of(&lp.common.lv.store, id)
                    && let Some(f) = lp.common.lv.bodies.falling.get_mut(key)
                {
                    f.previous = v;
                    f.ground.on_ground = true;
                    let angles = rotation.map(|r| {
                        f.rotation = teleport_angles(f.rotation, r);
                        f.rotation
                    });
                    self.teleport_store_pose(lp, key, v, angles);
                }
            }
            Target::Rocket(id) => {
                if let Some(key) = entity_key_of(&lp.common.lv.store, id)
                    && let Some(r) = lp.common.lv.bodies.rockets.get_mut(key)
                {
                    r.previous = v;
                    r.ground.on_ground = true;
                    let angles = rotation.map(|rot| {
                        r.rotation = teleport_angles(r.rotation, rot);
                        r.previous_rotation = r.rotation;
                        r.rotation
                    });
                    self.teleport_store_pose(lp, key, v, angles);
                }
            }
            Target::Trident(id) => {
                if let Some(key) = entity_key_of(&lp.common.lv.store, id)
                    && let Some(t) = lp.common.lv.bodies.tridents.get_mut(key)
                {
                    t.previous = v;
                    t.ground.on_ground = true;
                    let angles = rotation.map(|r| {
                        let [yaw, pitch] = teleport_angles([t.yaw, t.pitch], r);
                        (t.yaw, t.pitch, t.previous_yaw, t.previous_pitch) =
                            (yaw, pitch, yaw, pitch);
                        [yaw, pitch]
                    });
                    self.teleport_store_pose(lp, key, v, angles);
                }
            }
            Target::Spawner(id) => {
                if let Some(key) = entity_key_of(&lp.common.lv.store, id)
                    && lp.common.lv.bodies.ominous_spawners.contains(key)
                {
                    self.teleport_store_pose(lp, key, v, None);
                }
            }
            Target::Eye(id) => {
                if let Some(key) = entity_key_of(&lp.common.lv.store, id)
                    && lp.common.lv.bodies.eyes.contains(key)
                {
                    let angles = base_angles(lp, key, rotation);
                    self.teleport_store_pose(lp, key, v, angles);
                }
            }
            Target::Cloud(id) => {
                if let Some(key) = entity_key_of(&lp.common.lv.store, id)
                    && let Some(c) = lp.common.lv.bodies.clouds.get_mut(key)
                {
                    c.at = pos;
                    self.teleport_store_pose(lp, key, v, None);
                }
            }
            Target::Bolt(id) => {
                if let Some(key) = entity_key_of(&lp.common.lv.store, id)
                    && lp.common.lv.bodies.bolts.contains(key)
                {
                    let angles = base_angles(lp, key, rotation);
                    self.teleport_store_pose(lp, key, v, angles);
                }
            }
            // A hook follows its own tick and a dragon part its dragon's.
            Target::Frame(_) | Target::Painting(_) => self.teleport_hanging(lp, t, v),
            Target::Hook(_) | Target::DragonPart(_) | Target::Knot(_) => {}
        }
        if !matches!(t, Target::Player | Target::Guest(_) | Target::Mob(_))
            && let Some(key) = t
                .non_player_entity_id()
                .and_then(|id| entity_key_of(&lp.common.lv.store, id as u32))
        {
            if let Some(velocity) = lp.common.lv.store.base(key).map(|base| base.velocity)
                && let Some((mut actor, _)) = self.edit_server(lp).turn_view(key)
            {
                actor.set_velocity(teleport_velocity(velocity, relative, false));
                actor.set_on_ground(true);
            }
            if let Target::Dragon(_) = t
                && let Some(dragon) = lp.common.lv.bodies.dragons.get_mut(key)
            {
                dragon.teleport_motion(relative);
            }
        }
        self.announce_vehicle_teleport(lp, t, &riding);
        from
    }

    /// `TeleportCommand.performTeleport`'s `EntityTeleportEvent.TeleportCommand`:
    /// where `t` goes in `level`, or None when a mod canceled the teleport.
    /// A target that is not a number keeps the command's. Only a server's
    /// entities with a network id are asked.
    pub(in crate::game::server_side) fn teleport_command_target(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
        level: super::Dim,
        pos: [f64; 3],
    ) -> Option<[f64; 3]> {
        let (Some(entity), Some(from)) =
            (self.network_entity_id(lp, t), self.target_position(lp, t))
        else {
            return Some(pos);
        };
        if !self.native_authoritative() {
            return Some(pos);
        }
        let mut to = pos;
        let mut cancel = false;
        self.native_teleport_command(lp, level.id(), entity as u32, from, &mut to, &mut cancel);
        if cancel {
            return None;
        }
        Some(if to.iter().all(|v| v.is_finite()) {
            to
        } else {
            pos
        })
    }
    /// `TimeCommand.getDefaultClock`: explicit registered clocks and dimension defaults are
    /// separate; built-in timelines and markers belong only to Overworld.
    pub(in crate::game::server_side) fn cmd_time(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: &str,
        ctx: &Context,
    ) -> R<i32> {
        if id == "time.query.gametime" {
            let t = self.level_data.game_time;
            self.feedback_unbroadcast(lp, Text::tr("commands.time.query.gametime", &[&t]));
            return Ok((t % i64::from(i32::MAX)) as i32);
        }
        // `time of <clock>` names the clock; otherwise the dimension's default clock.
        let clock = match ctx.get("clock") {
            Some(Arg::Resource(c)) => c.clone(),
            _ => match self.dimension_type(lp).default_clock.clone() {
                Some(clock) => clock,
                None => {
                    return Err(err(
                        "commands.time.no_default_clock",
                        &[&lp.common.lv.dim().id()],
                    ));
                }
            },
        };
        let Ok(clock_id) = self.common.ui.clocks.clock_for(Some(&clock)) else {
            return Err(err(
                "argument.resource.not_found",
                &[&clock, &"minecraft:world_clock"],
            ));
        };
        let total = self.common.ui.clocks.total(clock_id);
        match id {
            "time.set" => {
                let t = i64::from(Self::int(ctx, "time").unwrap_or(0));
                if total == t {
                    return Err(err("commands.time.set.already_at_time", &[&clock, &t]));
                }
                let mut cancel = false;
                self.native_time_skip(
                    lp,
                    lp.common.lv.dim().id(),
                    total,
                    t,
                    "command",
                    &mut cancel,
                );
                if !cancel {
                    self.common.ui.clocks.set_total(clock_id, t);
                    self.common.ui.clocks.state_mut(clock_id).partial = 0.0;
                    self.server_sync_hub_clocks(lp);
                }
                self.feedback(lp, Text::tr("commands.time.set.absolute", &[&clock, &t]));
                Ok(t as i32)
            }
            "time.set.marker" => {
                let Some(Arg::Resource(marker)) = ctx.get("timemarker").cloned() else {
                    return Ok(0);
                };
                let Some((m, target)) = self
                    .ui
                    .markers
                    .get(&(clock.clone(), marker.clone()))
                    .copied()
                    .and_then(|m| Some((m, m.resolve(total)?)))
                else {
                    return Err(err(
                        "commands.time.no_time_marker_found",
                        &[&marker, &clock],
                    ));
                };
                if m.occurs_at(total) {
                    return Err(err(
                        "commands.time.set.already_at_time_marker",
                        &[&clock, &marker],
                    ));
                }
                let mut cancel = false;
                self.native_time_skip(
                    lp,
                    lp.common.lv.dim().id(),
                    total,
                    target,
                    "command",
                    &mut cancel,
                );
                if !cancel {
                    self.common.ui.clocks.set_total(clock_id, target);
                    self.common.ui.clocks.state_mut(clock_id).partial = 0.0;
                    self.server_sync_hub_clocks(lp);
                }
                self.feedback(
                    lp,
                    Text::tr("commands.time.set.time_marker", &[&clock, &marker]),
                );
                Ok((self.common.ui.clocks.total(clock_id) % i64::from(i32::MAX)) as i32)
            }
            "time.add" => {
                let t = i64::from(Self::int(ctx, "time").unwrap_or(0));
                let target = (total + t).max(0);
                let mut cancel = false;
                self.native_time_skip(
                    lp,
                    lp.common.lv.dim().id(),
                    total,
                    target,
                    "command",
                    &mut cancel,
                );
                if !cancel {
                    self.common.ui.clocks.set_total(clock_id, target);
                    self.server_sync_hub_clocks(lp);
                }
                let now = self.common.ui.clocks.total(clock_id);
                self.feedback(lp, Text::tr("commands.time.set.absolute", &[&clock, &now]));
                Ok((now % i64::from(i32::MAX)) as i32)
            }
            "time.pause" | "time.resume" => {
                let pause = id == "time.pause";
                if self.common.ui.clocks.state(clock_id).paused == pause {
                    return Err(err(
                        if pause {
                            "commands.time.pause.already_paused"
                        } else {
                            "commands.time.pause.already_running"
                        },
                        &[&clock],
                    ));
                }
                self.common.ui.clocks.state_mut(clock_id).paused = pause;
                self.feedback(
                    lp,
                    Text::tr(
                        if pause {
                            "commands.time.pause"
                        } else {
                            "commands.time.resume"
                        },
                        &[&clock],
                    ),
                );
                Ok(1)
            }
            "time.rate" => {
                let rate = match ctx.get("rate") {
                    Some(Arg::Float(r)) => *r,
                    _ => 1.0,
                };
                if self.common.ui.clocks.state(clock_id).rate == rate {
                    return Err(err(
                        "commands.time.rate.already_same",
                        &[&clock, &float_to_string(rate)],
                    ));
                }
                self.common.ui.clocks.state_mut(clock_id).rate = rate;
                self.feedback(
                    lp,
                    Text::tr("commands.time.rate", &[&clock, &float_to_string(rate)]),
                );
                Ok(1)
            }
            "time.query.time" => {
                self.feedback_unbroadcast(
                    lp,
                    Text::tr("commands.time.query.absolute", &[&clock, &total]),
                );
                Ok((total % i64::from(i32::MAX)) as i32)
            }
            "time.query.timeline" | "time.query.repetition" => {
                let Some(Arg::Resource(timeline)) = ctx.get("timeline").cloned() else {
                    return Ok(0);
                };
                let Some(period) = self
                    .ui
                    .timelines
                    .get(&timeline)
                    .filter(|(c, _)| c == &clock)
                    .map(|(_, period)| *period)
                else {
                    return Err(err(
                        "commands.time.wrong_timeline_for_clock",
                        &[&timeline, &clock],
                    ));
                };
                if id == "time.query.timeline" {
                    let ticks = period.map_or(total, |p| total.rem_euclid(p));
                    self.feedback_unbroadcast(
                        lp,
                        Text::tr("commands.time.query.timeline", &[&timeline, &ticks]),
                    );
                    Ok(ticks as i32)
                } else {
                    let reps = period.map_or(0, |p| total / p);
                    self.feedback_unbroadcast(
                        lp,
                        Text::tr(
                            "commands.time.query.timeline.repetitions",
                            &[&timeline, &reps],
                        ),
                    );
                    Ok(reps as i32)
                }
            }
            _ => Ok(0),
        }
    }
    pub(in crate::game::server_side) fn cmd_weather(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let duration = Self::int(ctx, "duration");
        let sample = |min: i32, max: i32, r: &mut sunrise_core::random::LevelRandom| {
            min + r.next_int_bound(max - min + 1).unwrap_or(0)
        };
        let (key, clear, time, raining, thundering) = if ctx.has("clear") {
            (
                "commands.weather.set.clear",
                duration.unwrap_or_else(|| {
                    sample(12_000, 180_000, lp.common.lv.world.random.get_mut())
                }),
                0,
                false,
                false,
            )
        } else if ctx.has("rain") {
            (
                "commands.weather.set.rain",
                0,
                duration
                    .unwrap_or_else(|| sample(12_000, 24_000, lp.common.lv.world.random.get_mut())),
                true,
                false,
            )
        } else {
            (
                "commands.weather.set.thunder",
                0,
                duration
                    .unwrap_or_else(|| sample(3_600, 15_600, lp.common.lv.world.random.get_mut())),
                true,
                true,
            )
        };
        if !self.set_weather_parameters(
            lp,
            lp.common.lv.dim().id(),
            clear,
            time,
            raining,
            thundering,
        ) {
            return Err(err("command.failed", &[]));
        }
        self.feedback(lp, Text::translate(key, &[]));
        Ok(duration.unwrap_or(-1))
    }
    pub fn kill_target(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
    ) -> bool {
        // An entity in another level is killed in the level that holds it.
        self.in_target_level(lp, t, |g, lp| g.kill_target_in_level(lp, t))
            .unwrap_or(false)
    }
    pub(in crate::game::server_side) fn cmd_kill(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let targets = if ctx.get("targets").is_some() {
            without_knots(self.entities(lp, ctx, "targets", false)?)?
        } else {
            vec![self.implied_player(lp)]
        };
        let single_display = (targets.len() == 1).then(|| {
            let t = targets[0];
            // The identity of an entity in another level is read there before
            // `kill_target` removes it from that level.
            match self.in_target_level(lp, t, |g, lp| g.capture_kill_display(lp, t)) {
                Some(captured) => captured,
                None => self.capture_kill_display(lp, t),
            }
        });
        for &t in &targets {
            self.kill_target(lp, t);
        }
        let message = if let Some(captured) = single_display {
            let name = self.finish_kill_display(captured);
            Text::translate("commands.kill.success.single", &[name])
        } else {
            Text::tr("commands.kill.success.multiple", &[&targets.len()])
        };
        self.feedback(lp, message);
        Ok(targets.len() as i32)
    }
    /// `Level.isInSpawnableBounds(BlockPos.containing(pos))`: shared by
    /// `/summon` and `/execute summon` (`SummonCommand.createEntity`).
    pub(in crate::game::server_side) fn check_summon_bounds(pos: [f64; 3]) -> R<()> {
        if !(-30_000_000.0..30_000_000.0).contains(&pos[0])
            || !(-20_000_000.0..20_000_000.0).contains(&pos[1])
            || !(-30_000_000.0..30_000_000.0).contains(&pos[2])
        {
            return Err(err("commands.summon.invalidPosition", &[]));
        }
        Ok(())
    }
    /// BlockStateArgument -> registry state.
    pub(in crate::game) fn block_state(&self, b: &BlockInput) -> R<BlockStateId> {
        let state = sunrise_world::chunk::BlockState {
            name: b.id.clone(),
            properties: b.properties.iter().cloned().collect(),
        };
        self.common
            .pack
            .assets
            .registry
            .resolve(&state)
            .map_err(|_| err("argument.block.id.invalid", &[&b.id]))
    }
    /// BlockPredicateArgument test of the block at `p`: its state, then any
    /// `{...}` against the block entity's `saveWithFullMetadata`
    /// (`NbtUtils.compareNbt(…, true)`); no block entity fails.
    pub(in crate::game::server_side) fn block_matches(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        b: &BlockInput,
        p: [i32; 3],
    ) -> bool {
        let state = lp.common.lv.world.block(p[0], p[1], p[2]);
        if !self.command_block_state_matches(b, state) {
            return false;
        }
        let Some(nbt) = &b.nbt else { return true };
        // (the argument's own grammar, `TagParser`, as the predicate was read)
        let Ok(pattern) = sunrise_command::snbt::parse_fully(nbt) else {
            return false;
        };
        sunrise_game_data::nbt_path::compare_nbt(&pattern, self.block_entity_nbt(lp, p).as_ref())
    }
    /// The state part of `block_matches`: name or tag, then properties.
    pub(in crate::game) fn command_block_state_matches(
        &self,
        b: &BlockInput,
        state: BlockStateId,
    ) -> bool {
        block_predicate_matches_state(
            self.common.pack.assets.registry,
            [
                &self.common.res.items().block_tags,
                &self.items().block_tags,
            ],
            &b.id,
            b.tag,
            b.properties.iter().map(|(k, v)| (k.as_str(), v.as_str())),
            state,
        )
    }
    /// `BlockInput.overwriteWithDefinedProperties`: restore explicit command
    /// properties after normalizing the state against neighbouring blocks.
    pub(in crate::game::server_side) fn block_input_state(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        input: &BlockInput,
        state: BlockStateId,
        strict: bool,
    ) -> R<BlockStateId> {
        if strict {
            return Ok(state);
        }
        let updated = self.with_level(lp, |b, level, ticks| {
            let at = sunrise_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
            let updated = b.update_from_neighbour_shapes(level, ticks, at, state);
            if b.is_air(updated) { state } else { updated }
        });
        let registry = self.common.pack.assets.registry;
        let mut descriptor = registry
            .state(updated)
            .expect("registered block state")
            .clone();
        for (key, value) in &input.properties {
            if descriptor.properties.contains_key(key) {
                descriptor.properties.insert(key.clone(), value.clone());
            }
        }
        registry
            .resolve(&descriptor)
            .map_err(|_| err("argument.block.id.invalid", &[&input.id]))
    }
    /// Place a state like BlockInput.place: false when nothing changed.
    /// `BlockInput.place` for a block of a command. `command`: `/setblock` and `/fill` place with
    /// `UPDATE_CLIENTS | UPDATE_SKIP_BLOCK_ENTITY_SIDEEFFECTS`, so `Level.setBlock` notifies no neighbour,
    /// and send that notice themselves once the shape updates are done (`update_neighbours_on_block_set`):
    /// a block those shape updates pop off is gone before its neighbours are told of it.
    pub(in crate::game::server_side) fn place_state(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        state: BlockStateId,
        strict: bool,
        command: bool,
    ) -> R<bool> {
        let previous = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        if previous == state {
            return Ok(false);
        }
        self.ensure_stateful_entity_table(lp);
        self.sculk_prepare(lp);
        // A different block replaces the block entity (Level.setBlock).
        let (old, new) = (
            self.common.res.facts().get(previous).name.clone(),
            self.common.res.facts().get(state).name.clone(),
        );
        // The command clears the old block entity without its side effects
        // (UPDATE_SKIP_BLOCK_ENTITY_SIDEEFFECTS); the new block gets a fresh one.
        let key = (pos[0], pos[1], pos[2]);
        if old != new {
            self.jukebox_removed(lp, pos);
            lp.common.lv.world.block_entities.remove(&key);
        }
        if strict {
            self.with_level(lp, |b, level, ticks| {
                b.set_block(
                    level,
                    ticks,
                    sunrise_core::position::BlockPos::new(pos[0], pos[1], pos[2]),
                    state,
                    sunrise_world::level::flags::UPDATE_CLIENTS
                        | sunrise_world::level::flags::UPDATE_SKIP_ALL_SIDEEFFECTS,
                );
            });
            self.server_process_level_events(lp)
                .map_err(|e| CommandError::new(Text::literal(e.to_string())))?;
        } else if command {
            self.level_set_with_flags(
                lp,
                pos,
                state,
                sunrise_world::level::flags::UPDATE_CLIENTS
                    | sunrise_world::level::flags::UPDATE_SKIP_BLOCK_ENTITY_SIDEEFFECTS,
            )
            .map_err(|e| CommandError::new(Text::literal(e.to_string())))?;
        } else {
            self.level_set(lp, pos, state)
                .map_err(|e| CommandError::new(Text::literal(e.to_string())))?;
        }
        // LevelChunk.setBlockState creates it when the block, not the state, is still
        // there after onPlace: a powered hopper turns itself `enabled=false`.
        let landed = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        let needs_entity =
            !lp.common.lv.world.block_entities.stateful_entity(landed.0) && old != new;
        if needs_entity
            && self.common.res.facts().get(landed).name == new
            && !self.sculk_place_entity(lp, landed)
            && let Some(entity) = self.new_block_entity_for_state(lp, landed)
        {
            lp.common.lv.world.block_entities.insert(key, entity);
        }
        Ok(true)
    }
    /// `ServerLevel.updateNeighboursOnBlockSet` (`Behaviours::update_neighbours_on_block_set`) for the
    /// block now at `pos`, which replaced `old`.
    pub(in crate::game) fn update_neighbours_on_block_set(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        old: BlockStateId,
    ) -> R<()> {
        self.with_level(lp, |b, level, ticks| {
            b.update_neighbours_on_block_set(
                level,
                ticks,
                sunrise_core::position::BlockPos::new(pos[0], pos[1], pos[2]),
                old,
            );
        });
        self.server_process_level_events(lp)
            .map_err(|e| CommandError::new(Text::literal(e.to_string())))
    }
    /// `Level.destroyBlock(pos, true)` through the behaviour library: the
    /// destroy event, the block's drops without a tool or breaker, then its
    /// fluid's block, the block entity spilling its contents on the way.
    pub fn destroy_block_dropping(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) -> R<()> {
        self.destroy_block_by(lp, pos, None)
    }
    /// `Level.destroyBlock(pos, true, entity)`: [`Self::destroy_block_dropping`]
    /// with `entity` as the loot's `LootContextParams.THIS_ENTITY`.
    pub(in crate::game) fn destroy_block_by(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        entity: Option<u32>,
    ) -> R<()> {
        let at = sunrise_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
        let entity = self.loot_entity_ref(entity);
        self.with_level(lp, |b, level, ticks| {
            level.drop_entity = entity;
            level.drop_breaker_at = entity.map(|_| at);
            b.destroy_block(level, ticks, at, true)
        });
        self.server_process_level_events(lp)
            .map_err(|e| CommandError::new(Text::literal(e.to_string())))
    }
    /// The block entity part of `BlockInput.place`: load the block entity
    /// from the argument's tag; true when its saved data changed.
    pub fn load_block_entity_nbt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        nbt: &str,
    ) -> bool {
        let Ok((tag, _)) = sunrise_core::nbt::parse_snbt(nbt) else {
            return false;
        };
        self.load_block_entity_tag(lp, pos, tag)
    }

    /// `RandomizableContainer.unpackLootTable` for a player who opens a
    /// container: a roll the container still holds fires
    /// `player_generates_container_loot` for its table, and from then on the
    /// container saves its items, not the table.
    pub(in crate::game) fn unpack_opened_loot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
        _name: &str,
    ) {
        let player = self.native_acting_player(lp);
        self.unpack_loot(
            lp,
            sunrise_gameplay_common::game::container_loot_level::LootTarget::Block(key),
            player,
        );
        if let Some((other, _)) = self.common.chest_partner(&lp.common, key) {
            self.unpack_loot(
                lp,
                sunrise_gameplay_common::game::container_loot_level::LootTarget::Block(other),
                player,
            );
        }
    }
    /// Install a command's table without rolling. Raw NBT reads keep it pending.
    pub(in crate::game) fn take_loot_table(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: (i32, i32, i32),
        tag: &sunrise_core::nbt::Tag,
        entity: &mut sunrise_level::containers::BlockEntity,
    ) -> bool {
        let block = self.data_block_name(&lp.common, [key.0, key.1, key.2]);
        let pending = sunrise_sim::save::randomizable_container(entity, &block)
            .then(|| sunrise_sim::save::PendingContainerLoot::from_tag(tag))
            .flatten();
        let mut changed = false;
        lp.common.lv.world.with_chunk_extras(key, |extras| {
            changed = extras.pending_loot.get(&key) != pending.as_ref();
            extras.pending_loot.remove(&key);
            extras.pending_loot.extend(pending.map(|p| (key, p)));
        });
        changed
    }
    /// Raw NBT inspection overlays metadata without unpacking the inventory: a container's
    /// table, which a slotless mod block entity at `block` never has (its `LootTable` field is
    /// its own).
    pub fn write_pending_loot(
        world: &sunrise_level::world::World,
        key: (i32, i32, i32),
        block: &str,
        tag: &mut sunrise_core::nbt::Tag,
    ) {
        if !world
            .block_entities
            .get(&key)
            .is_some_and(|entity| sunrise_sim::save::randomizable_container(entity, block))
        {
            return;
        }
        if let sunrise_core::nbt::Tag::Compound(map) = tag {
            map.remove_str("LootTable");
            map.remove_str("LootTableSeed");
            if let Some(pending) = world
                .chunks
                .get(&(key.0 >> 4, key.2 >> 4))
                .and_then(|c| c.saved.as_ref())
                .and_then(|s| s.pending_loot.get(&key))
            {
                let path = sunrise_sim::save::block_entity_encode::mod_items_path(block);
                sunrise_game_data::block_entity_nbt::lift_items(map, path);
                let items = map.get_str("Items").cloned();
                pending.write_tags(map);
                if world
                    .block_entities
                    .get(&key)
                    .is_some_and(|e| e.slots().iter().any(Option::is_some))
                {
                    map.extend(items.map(|items| ("Items".into(), items)));
                    sunrise_game_data::block_entity_nbt::nest_items(map, path);
                }
            }
        }
    }
    /// `CloneCommands`: `from <sourceDimension>` is resolved as `begin` is
    /// read, `to <targetDimension>` as `destination` is
    /// (`DimensionArgument.getDimension`), each position checked loaded in its
    /// own level (`BlockPosArgument.getLoadedBlockPos`): an unknown source fails
    /// before an unknown target. The blocks are read in the source level and
    /// placed in the target level. The command's own level is back in place,
    /// whatever happened, before the command reports.
    pub(in crate::game::server_side) fn cmd_clone(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let count = self.clone_levels(lp, ctx)?;
        self.feedback(lp, Text::tr("commands.clone.success", &[&count]));
        Ok(count)
    }
    /// `BlockPosArgument.getLoadedBlockPos` (`Level.isInWorldBounds`) in the
    /// level a dimension argument names, or, without one, the command's own.
    pub(in crate::game::server_side) fn clone_loaded(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dim: Option<Dim>,
        here: Dim,
        source_level: Dim,
        p: [i32; 3],
    ) -> R<()> {
        let dim = match dim {
            Some(dim) => dim,
            None if source_level == here => here,
            None => return Err(err("argument.pos.unloaded", &[])),
        };
        self.in_clone_level(lp, dim, |_, lp| {
            if !lp
                .common
                .lv
                .world
                .chunks
                .contains_key(&(p[0] >> 4, p[2] >> 4))
            {
                return Err(err("argument.pos.unloaded", &[]));
            }
            if p[1] < lp.common.lv.world.shape.min_y || p[1] >= lp.common.lv.world.shape.max_y() {
                return Err(err("argument.pos.outofworld", &[]));
            }
            Ok(())
        })
    }
    /// `DimensionArgument.getDimension`: a built-in dimension, or
    /// `argument.dimension.invalid`; None when the argument is absent.
    pub(in crate::game::server_side) fn clone_dimension(
        &self,
        ctx: &Context,
        name: &str,
    ) -> R<Option<Dim>> {
        let Some(Arg::Resource(id)) = ctx.get(name) else {
            return Ok(None);
        };
        if !matches!(
            id.as_str(),
            "minecraft:overworld" | "minecraft:the_nether" | "minecraft:the_end"
        ) {
            return Err(err("argument.dimension.invalid", &[id]));
        }
        Ok(Dim::try_from_id(id))
    }
    /// Run `f` in a scope of `dim`'s level, admitting it when closed; a level that cannot be entered fails the clone.
    pub(in crate::game) fn in_clone_level<T>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dim: Dim,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> R<T>,
    ) -> R<T> {
        let Some(arg) = DimArg::command(CommandText::new(dim.id())) else {
            return Err(err("commands.clone.failed", &[]));
        };
        let choice = LevelChoice::argument(arg, ArgumentUse::CloneArgument);
        let entered = self
            .admit_level(lp, choice)
            .and_then(|id| Ok(self.run_in_level(lp, id, f)?));
        match entered {
            Ok(result) => result,
            Err(e) => {
                log::warn!("could not enter {}: {e}", dim.id());
                Err(err("commands.clone.failed", &[]))
            }
        }
    }
    /// AdvancementCommands.perform / performCriterion.
    pub(in crate::game::server_side) fn cmd_advancement(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let targets = self.entities(lp, ctx, "targets", true)?;
        self.load_advancements(lp);
        let tree = self.common.adv.tree.clone();
        let grant = ctx.has("grant");
        let key = if grant { "grant" } else { "revoke" };
        let index = match ctx.get("advancement") {
            Some(Arg::Resource(id)) => Some(
                tree.find_id(id)
                    .ok_or_else(|| err("advancement.advancementNotFound", &[id]))?,
            ),
            _ => None,
        };
        if let (Some(i), Some(Arg::Str(criterion))) = (index, ctx.get("criterion")) {
            let a = &tree.list[i];
            let name = super::advancements::adv_name(a);
            if !a.criteria.iter().any(|c| &c.name == criterion) {
                return Err(CommandError::new(Text::translate(
                    "commands.advancement.criterionNotFound",
                    &[name, Text::literal(criterion.clone())],
                )));
            }
            // AdvancementCommands.performCriterion: each selected player's own turn.
            let results = self.advancement_turns(lp, &targets, |g, lp| {
                i32::from(if grant {
                    g.grant_advancement(lp, i, Some(criterion))
                } else {
                    g.revoke_advancement(lp, i, Some(criterion))
                })
            });
            let (who, many) = self.advancement_subject(lp, &results);
            let to = if many { "many" } else { "one" };
            let args = [Text::literal(criterion.clone()), name, who];
            if results.iter().map(|r| r.1).sum::<i32>() == 0 {
                return Err(CommandError::new(Text::translate(
                    &format!("commands.advancement.{key}.criterion.to.{to}.failure"),
                    &args,
                )));
            }
            self.feedback(
                lp,
                Text::translate(
                    &format!("commands.advancement.{key}.criterion.to.{to}.success"),
                    &args,
                ),
            );
            return Ok(results.iter().map(|r| r.1).sum());
        }
        // getAdvancements: parents first (nearest up), the target, then
        // the subtree depth first.
        let list: Vec<usize> = match index {
            None => (0..tree.list.len()).collect(),
            Some(i) => {
                let mut out = Vec::new();
                if ctx.has("until") || ctx.has("through") {
                    let mut p = tree.list[i].parent.as_ref();
                    while let Some(pi) = p.and_then(|id| tree.find_id(id)) {
                        out.push(pi);
                        p = tree.list[pi].parent.as_ref();
                    }
                }
                out.push(i);
                if ctx.has("from") || ctx.has("through") {
                    let kids = tree.children();
                    fn add(kids: &[Vec<usize>], i: usize, out: &mut Vec<usize>) {
                        for &c in &kids[i] {
                            out.push(c);
                            add(kids, c, out);
                        }
                    }
                    add(&kids, i, &mut out);
                }
                out
            }
        };
        let quiet = index.is_none();
        // AdvancementCommands.perform: Action.perform for each selected player.
        let results = self.advancement_turns(lp, &targets, |g, lp| {
            let was_quiet = std::mem::replace(&mut g.adv.quiet, quiet);
            let mut count = 0;
            for &i in &list {
                let changed = if grant {
                    g.grant_advancement(lp, i, None)
                } else {
                    g.revoke_advancement(lp, i, None)
                };
                count += i32::from(changed);
            }
            g.adv.quiet = was_quiet;
            count
        });
        let total: i32 = results.iter().map(|r| r.1).sum();
        let (who, many) = self.advancement_subject(lp, &results);
        let to = if many { "many" } else { "one" };
        let (what, first) = if list.len() == 1 {
            ("one", super::advancements::adv_name(&tree.list[list[0]]))
        } else {
            ("many", Text::literal(list.len().to_string()))
        };
        let args = [first, who];
        if total == 0 {
            return Err(CommandError::new(Text::translate(
                &format!("commands.advancement.{key}.{what}.to.{to}.failure"),
                &args,
            )));
        }
        self.feedback(
            lp,
            Text::translate(
                &format!("commands.advancement.{key}.{what}.to.{to}.success"),
                &args,
            ),
        );
        Ok(total)
    }
    /// Run `f` as each selected player's own turn and collect what it changed;
    /// a target without a turn counts as unchanged, like in `cmd_clear`.
    pub(in crate::game) fn advancement_turns(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        targets: &[Target],
        f: impl Fn(&mut Self, &mut crate::game::server_side::ServerTurn) -> i32,
    ) -> Vec<(Target, i32)> {
        targets
            .iter()
            .map(|&t| (t, self.for_player(lp, t, &f).unwrap_or(0)))
            .collect()
    }
    /// The player argument of the advancement feedback: with the tracker's
    /// NON_ZERO elements on success and every element on failure, the one
    /// player's name, else the count (CommandResponseTracker.dispatch).
    pub(in crate::game) fn advancement_subject(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        results: &[(Target, i32)],
    ) -> (Text, bool) {
        let changed: Vec<Target> = results.iter().filter(|r| r.1 != 0).map(|r| r.0).collect();
        let picked: Vec<Target> = if changed.is_empty() {
            results.iter().map(|r| r.0).collect()
        } else {
            changed
        };
        match picked.as_slice() {
            [t] => (self.target_name(lp, *t), false),
            _ => (Text::literal(picked.len().to_string()), true),
        }
    }
    pub(in crate::game::server_side) fn cmd_experience(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let levels = ctx.has("levels");
        let unit = if levels { "levels" } else { "points" };
        if ctx.has("query") {
            let target = self.entities(lp, ctx, "target", true)?[0];
            // ExperienceCommand.queryExperience: the target's own level or points.
            let value = self
                .for_player(lp, target, |_g, lp| {
                    let e = &lp.common.pl.experience;
                    if levels {
                        e.level
                    } else {
                        (e.progress * sunrise_sim::entities::Experience::needed(e.level) as f32)
                            as i32
                    }
                })
                .unwrap_or(0);
            self.feedback_unbroadcast(
                lp,
                Text::translate(
                    &format!("commands.experience.query.{unit}"),
                    &[
                        self.target_name(lp, target),
                        Text::literal(value.to_string()),
                    ],
                ),
            );
            return Ok(value);
        }
        let targets = self.entities(lp, ctx, "target", true)?;
        let amount = Self::int(ctx, "amount").unwrap_or(0);
        let add = ctx.has("add");
        let op = if add { "add" } else { "set" };
        // Every target changes (a set of points can be refused for some).
        let changed: Vec<Target> = targets
            .iter()
            .copied()
            .filter(|&t| {
                self.for_player(lp, t, |g, lp| g.change_experience(lp, add, levels, amount))
                    == Some(true)
            })
            .collect();
        if changed.is_empty() {
            return Err(err("commands.experience.set.points.invalid", &[]));
        }
        let (key, who) = match changed[..] {
            [only] => ("single", self.target_name(lp, only)),
            _ => ("multiple", Text::literal(changed.len().to_string())),
        };
        self.feedback(
            lp,
            Text::translate(
                &format!("commands.experience.{op}.{unit}.success.{key}"),
                &[Text::literal(amount.to_string()), who],
            ),
        );
        Ok(changed.len() as i32)
    }
    /// ExperienceCommand's add and set on the player in place: false when
    /// the points to set do not fit the level.
    pub(in crate::game) fn change_experience(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        add: bool,
        levels: bool,
        amount: i32,
    ) -> bool {
        if add {
            if levels {
                // Player.giveExperienceLevels handles the strict negative
                // boundary and emits the level-change hook itself.
                self.give_levels(lp, amount);
                return true;
            } else {
                self.give_experience_points(lp, amount);
            }
            return true;
        }
        if levels {
            self.set_experience_levels(lp, amount);
        } else {
            let needed = sunrise_sim::entities::Experience::needed(lp.common.pl.experience.level);
            if amount > needed - 1 {
                return false;
            }
            lp.common.pl.experience.progress = amount as f32 / needed as f32;
        }
        true
    }
    /// `ServerPlayer.setExperienceLevels` writes an absolute level without granting experience.
    pub(in crate::game::server_side) fn set_experience_levels(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: i32,
    ) {
        let old_level = lp.common.pl.experience.level;
        lp.common.pl.experience.level = level;
        self.native_player_level_changed(lp, old_level);
    }

    /// `GameRules.set` as the `/gamerule` command and the management protocol call it: the rule changes, the
    /// world follows it, and a dedicated server tells the event stream (`MinecraftServer.onGameRuleChanged`
    /// tells the management protocol's clients).
    pub fn set_game_rule(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        rule: &gamerules::Rule,
        value: Value,
        actor: Option<mod_api::PlayerRef>,
    ) {
        if self.common.ui.rules.set(&rule.name, value) {
            self.game_rule_changed(lp, &rule.name, value, actor);
        }
        self.common.sync_rules(&mut lp.common);
        if self.common.is_dedicated_server() {
            let (value_type, json) = match value {
                Value::Bool(b) => ("boolean", serde_json::json!(b)),
                Value::Int(i) => ("integer", serde_json::json!(i)),
            };
            super::dedicated::events::record_server(
                "gamerule",
                serde_json::json!({
                    "key": rule.name.clone(),
                    "valueType": value_type,
                    "value": json,
                }),
            );
        }
    }
    pub(in crate::game::server_side) fn cmd_spawnpoint(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let targets = if ctx.get("targets").is_some() {
            self.entities(lp, ctx, "targets", true)?
        } else {
            vec![Target::Player]
        };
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
        let yaw = wrap_degrees(rot[0]);
        let pitch = rot[1].clamp(-90.0, 90.0);
        // SetSpawnCommand: a forced point in the source's level, for each target.
        let level = lp.common.lv.dim();
        for &t in &targets {
            self.for_player(lp, t, |g, lp| {
                g.set_respawn_point(
                    lp,
                    Some(super::respawn_anchor::RespawnConfig::forced(
                        level, pos, yaw, pitch,
                    )),
                );
            });
        }
        let dim = Text::literal(lp.common.lv.dim().id());
        let p = pos.map(|v| Text::literal(v.to_string()));
        let mut args = vec![
            p[0].clone(),
            p[1].clone(),
            p[2].clone(),
            Text::literal(float_to_string(yaw)),
            Text::literal(float_to_string(pitch)),
            dim,
        ];
        let key = if targets.len() == 1 {
            args.push(self.target_name(lp, targets[0]));
            "commands.spawnpoint.success.single"
        } else {
            args.push(Text::literal(targets.len().to_string()));
            "commands.spawnpoint.success.multiple"
        };
        self.feedback(lp, Text::translate(key, &args));
        Ok(targets.len() as i32)
    }
    /// `LevelData.setRespawnData(RespawnData.of(..))`: the world's spawn (level.dat `spawn`)
    /// moves to `pos`, its yaw wrapped and its pitch clamped, and `spawn_change` fires.
    pub(in crate::game::server_side) fn set_world_spawn(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dimension: Dim,
        pos: [i32; 3],
        [yaw, pitch]: [f32; 2],
    ) -> [f32; 2] {
        let rot = [wrap_degrees(yaw), pitch.clamp(-90.0, 90.0)];
        let previous_point = self.world_spawn_position().map(|v| v.floor() as i32);
        let old_angle = self.common.level.world_spawn_angle;
        let old_level = self.world_spawn_level();
        let old = self.common.level.world_spawn.replace(pos);
        self.common.level.world_spawn_angle = rot;
        self.common.level.world_spawn_dimension =
            (dimension != Dim::Overworld).then(|| dimension.id().to_owned());
        if previous_point != pos
            || old_angle.map(f32::to_bits) != rot.map(f32::to_bits)
            || old_level != dimension
        {
            self.lan_broadcast_world_spawn();
        }
        self.native_spawn_change(lp, dimension.id(), pos, rot);
        // A player whose fallback is the world spawn (no spawnpoint of its
        // own; a bed or an anchor that is gone falls back to it) respawns at
        // the new one.
        let floor = |s: Vec3| [s.x.floor() as i32, s.y.floor() as i32, s.z.floor() as i32];
        if lp.common.pl.spawn.map(floor) == old {
            lp.common.pl.spawn = Some(Vec3::new(
                f64::from(pos[0]) + 0.5,
                f64::from(pos[1]),
                f64::from(pos[2]) + 0.5,
            ));
        }
        rot
    }
    pub(in crate::game) fn item_matches(&self, predicate: &ItemInput, item: &str) -> bool {
        if predicate.any {
            return true;
        }
        if predicate.tag {
            let tag = predicate.id.trim_start_matches("minecraft:");
            return self
                .common
                .res
                .items()
                .item_tags
                .get(tag)
                .or_else(|| self.items().item_tags.get(&predicate.id))
                .is_some_and(|s| {
                    s.contains(item) || s.contains(item.trim_start_matches("minecraft:"))
                });
        }
        predicate.id == item
    }
    /// `ItemPredicateArgument`: the item test and its `[...]` component
    /// tests (presence, `=` equality, `!` negation, `|` alternatives).
    pub fn stack_matches(&self, predicate: &ItemInput, stack: &ItemStack) -> bool {
        if !self.item_matches(predicate, &stack.item) {
            return false;
        }
        let Some(tests) = predicate.components.as_deref() else {
            return true;
        };
        let inner = java_trim(tests)
            .strip_prefix('[')
            .and_then(|t| t.strip_suffix(']'))
            .unwrap_or("");
        let components = sunrise_items::item_data::effective_components(stack, self.items());
        let test = |term: &str| -> bool {
            let term = java_trim(term);
            let (negated, term) = match term.strip_prefix('!') {
                Some(t) => (true, java_trim(t)),
                None => (false, term),
            };
            let split = term.find(['=', '~']).unwrap_or(term.len());
            let id = java_trim(&term[..split]);
            let id = if id.contains(':') {
                id.to_owned()
            } else {
                format!("minecraft:{id}")
            };
            let present = components.get(&id.as_str().into());
            let result = match term[split..].chars().next() {
                // Both count wrappers in `ItemPredicateArgument` use the live
                // stack count and the same integer bounds matcher.
                Some('=' | '~') if id == "minecraft:count" => {
                    let value = sunrise_core::nbt::parse_snbt(java_trim(&term[split + 1..]));
                    value.is_ok_and(|(v, _)| item_count::matches(stack.count, &v))
                }
                Some('=') => {
                    let value = sunrise_core::nbt::parse_snbt(java_trim(&term[split + 1..]))
                        .ok()
                        .map(|(t, _)| t);
                    match (present, value) {
                        (Some(have), Some(want)) => {
                            sunrise_world::loot::component_value_equals(&id, &want, have)
                        }
                        _ => false,
                    }
                }
                Some('~') => {
                    // Component sub-predicates.
                    let value = sunrise_core::nbt::parse_snbt(java_trim(&term[split + 1..]))
                        .ok()
                        .map(|(t, _)| t);
                    match (id.as_str(), value) {
                        // `DamagePredicate.matches`: effective DAMAGE presence is required;
                        // durability is `max_damage.unwrap_or(0) - damage`.
                        ("minecraft:damage", Some(v)) => {
                            let damage = match present {
                                Some(tag) => sunrise_game_data::nbt_value::number(Some(tag))
                                    .map(|n| n as i32),
                                None if self.stack_component_present(stack, "minecraft:damage") => {
                                    Some(stack.damage as i32)
                                }
                                None => None,
                            };
                            damage.is_some_and(|damage| {
                                let max_damage = components
                                    .get(&"minecraft:max_damage".into())
                                    .and_then(|tag| sunrise_game_data::nbt_value::number(Some(tag)))
                                    .map_or(0, |n| n as i32);
                                sunrise_command::item::damage_predicate(&v)
                                    .is_ok_and(|predicate| predicate.matches(damage, max_damage))
                            })
                        }
                        ("minecraft:enchantments" | "minecraft:stored_enchantments", Some(v)) => {
                            let levels: Vec<_> =
                                sunrise_world::loot::item_predicates::enchantment_levels(present)
                                    .into_iter()
                                    .map(|(id, level)| (id.into(), level.max(0) as u32))
                                    .collect();
                            self.stack_component_present(stack, &id)
                                && self.enchantments_predicate(&v, &levels)
                        }
                        (_, Some(v)) => present.is_some_and(|have| {
                            sunrise_game_data::nbt_path::compare_nbt(&v, Some(have))
                        }),
                        _ => false,
                    }
                }
                // Count is a pseudo-component, not a catalog component.
                _ if id == "minecraft:count" => present.is_some(),
                _ => self.stack_component_present(stack, &id),
            };
            result != negated
        };
        split_top_level(inner, ',')
            .iter()
            .filter(|t| !java_trim(t).is_empty())
            .all(|term| split_top_level(term, '|').iter().any(|alt| test(alt)))
    }
    fn enchantments_predicate(
        &self,
        entries: &sunrise_core::nbt::Tag,
        levels: &[(std::sync::Arc<str>, u32)],
    ) -> bool {
        sunrise_command::item::enchantment_predicates(entries).is_ok_and(|predicates| {
            predicates.iter().all(|predicate| {
                predicate.contained_in(levels, |tag, id| {
                    self.registry_tag_contains("enchantment", tag, id)
                })
            })
        })
    }
    /// `ItemPredicateArgument.createComponentExistencePredicate`: the stack's
    /// effective component presence, with its patch ahead of its prototype.
    pub(in crate::game) fn stack_component_present(&self, stack: &ItemStack, id: &str) -> bool {
        // Read the modeled patch before saved-default elision. A removal wins
        // even when the actual item prototype supplies the component.
        if let Some(patch) = sunrise_items::item_data::components_tag(stack.damage, stack.data()) {
            if patch.get(&format!("!{id}")).is_some() {
                return false;
            }
            if patch.get(id).is_some() {
                return true;
            }
        }
        self.items()
            .get(&stack.item)
            .is_some_and(|item| item.components.iter().any(|key| key == id))
    }
    pub(in crate::game::server_side) fn cmd_clear(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let targets = if ctx.get("targets").is_some() {
            self.entities(lp, ctx, "targets", true)?
        } else {
            vec![Target::Player]
        };
        let predicate = match ctx.get("item") {
            Some(Arg::Item(i)) => i.clone(),
            _ => ItemInput {
                id: "*".into(),
                tag: false,
                any: true,
                components: None,
            },
        };
        let max = Self::int(ctx, "maxCount").unwrap_or(-1);
        let counting = max == 0;
        // ClearInventoryCommands.clearInventory: each player on their own.
        let mut removed = 0i32;
        let mut found = Vec::new();
        for &t in &targets {
            let n = self
                .for_player(lp, t, |g, lp| g.clear_matching(lp, &predicate, max))
                .unwrap_or(0);
            removed += n;
            if n != 0 {
                found.push(t);
            }
        }
        if removed == 0 {
            return Err(if targets.len() == 1 {
                CommandError::new(Text::translate(
                    "clear.failed.single",
                    &[self.target_name(lp, targets[0])],
                ))
            } else {
                err("clear.failed.multiple", &[&targets.len()])
            });
        }
        let kind = if counting { "test" } else { "success" };
        let (key, who) = match found[..] {
            [only] => ("single", self.target_name(lp, only)),
            _ => ("multiple", Text::literal(found.len().to_string())),
        };
        self.feedback(
            lp,
            Text::translate(
                &format!("commands.clear.{kind}.{key}"),
                &[Text::literal(removed.to_string()), who],
            ),
        );
        Ok(removed)
    }
    /// Inventory.clearOrCountMatchingItems for the player in place: `max`
    /// of the matching items go (all when negative, none and only counted
    /// when 0). Returns how many matched.
    pub(in crate::game) fn clear_matching(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        predicate: &ItemInput,
        max: i32,
    ) -> i32 {
        let counting = max == 0;
        // Inventory slots 0..40: main, armor feet to head, off hand;
        // then clearOrCountMatchingItems visits the crafting grid and carried stack.
        let mut removed = 0i32;
        let mut budget = if max < 0 { i32::MAX } else { max };
        let all = |_g: &Self| -> Vec<Option<ItemStack>> {
            let mut v: Vec<Option<ItemStack>> = lp.common.pl.inventory.clone();
            v.extend(lp.common.pl.armor.iter().rev().cloned());
            v.push(lp.common.pl.offhand.clone());
            v.extend(lp.common.pl.craft_grid.iter().cloned());
            v.push(lp.common.pl.carried.clone());
            v
        };
        let matching: Vec<bool> = all(self)
            .iter()
            .map(|s| s.as_ref().is_some_and(|s| self.stack_matches(predicate, s)))
            .collect();
        let mut slots: Vec<&mut Option<ItemStack>> = Vec::new();
        slots.extend(lp.common.pl.inventory.iter_mut());
        slots.extend(lp.common.pl.armor.iter_mut().rev());
        slots.push(&mut lp.common.pl.offhand);
        slots.extend(lp.common.pl.craft_grid.iter_mut());
        slots.push(&mut lp.common.pl.carried);
        for (slot, matches) in slots.into_iter().zip(matching) {
            if !matches {
                continue;
            }
            let Some(stack) = slot.as_mut() else { continue };
            let take = if counting {
                stack.count as i32
            } else {
                (stack.count as i32).min(budget)
            };
            removed += take;
            if !counting {
                budget -= take;
                stack.count -= take as u32;
                if stack.count == 0 {
                    *slot = None;
                }
                if budget == 0 {
                    break;
                }
            }
        }
        removed
    }
    /// `LocateCommand.locatePoi`: `PoiManager.findClosestWithType` within
    /// 256 blocks of the source, over the loaded chunks.
    pub(in crate::game::server_side) fn cmd_locate_poi(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let Some(Arg::Resource(poi)) = ctx.get("poi").cloned() else {
            return Ok(0);
        };
        let wanted: Vec<String> = match poi.strip_prefix('#') {
            Some(tag) => self.tag_entries("point_of_interest_type", tag),
            None => vec![poi.clone()],
        };
        let from = self.source_position(lp).map(|v| v.floor() as i32);
        const RANGE: i32 = 256;
        let mut cache: FxHashMap<u32, Option<&str>> = FxHashMap::default(); // LOOKUP: poi type by state
        let mut best: Option<(i64, [i32; 3], &str)> = None;
        let (cx0, cz0) = ((from[0] - RANGE) >> 4, (from[2] - RANGE) >> 4);
        let (cx1, cz1) = ((from[0] + RANGE) >> 4, (from[2] + RANGE) >> 4);
        for cx in cx0..=cx1 {
            for cz in cz0..=cz1 {
                let Some(chunk) = lp.common.lv.world.chunks.get(&(cx, cz)) else {
                    continue;
                };
                for (i, section) in chunk.sections.iter().enumerate() {
                    let mut wanted_state = |state: u32| {
                        cache
                            .entry(state)
                            .or_insert_with(|| {
                                self.poi_type(sunrise_world::registry::BlockStateId(state))
                                    .filter(|t| wanted.iter().any(|w| w == t))
                            })
                            .is_some()
                    };
                    if !section.blocks.maybe_has(&mut wanted_state) {
                        continue;
                    }
                    let base_y = lp.common.lv.world.bottom_y() + 16 * i as i32;
                    for j in 0..4096 {
                        let state = section.get(j);
                        let Some(kind) = cache.get(&state).copied().flatten() else {
                            continue;
                        };
                        let p = [
                            cx * 16 + (j & 15) as i32,
                            base_y + (j >> 8) as i32,
                            cz * 16 + ((j >> 4) & 15) as i32,
                        ];
                        let d = [p[0] - from[0], p[1] - from[1], p[2] - from[2]]
                            .map(|d| i64::from(d) * i64::from(d))
                            .iter()
                            .sum::<i64>();
                        if d <= i64::from(RANGE * RANGE) && best.is_none_or(|(b, _, _)| d < b) {
                            best = Some((d, p, kind));
                        }
                    }
                }
            }
        }
        let Some((_, p, kind)) = best else {
            return Err(CommandError::new(Text::tr(
                "commands.locate.poi.not_found",
                &[&poi],
            )));
        };
        let link = Text::teleport_link(p[0], None, p[2]);
        let (dx, dz) = (p[0] - from[0], p[2] - from[2]);
        let distance = ((dx * dx + dz * dz) as f32).sqrt().floor() as i32;
        let shown = if poi.starts_with('#') {
            format!("{poi} ({kind})")
        } else {
            poi
        };
        self.feedback(
            lp,
            Text::translate(
                "commands.locate.poi.success",
                &[
                    Text::literal(shown),
                    link,
                    Text::literal(distance.to_string()),
                ],
            ),
        );
        Ok(distance)
    }
    pub(in crate::game::server_side) fn cmd_locate(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: &str,
        ctx: &Context,
    ) -> R<i32> {
        let origin = self.source_position(lp);
        if id == "locate.biome" {
            let Some(Arg::Resource(biome)) = ctx.get("biome").cloned() else {
                return Ok(0);
            };
            // LocateCommand.locateBiome: BiomeSource.findClosestBiome3d with
            // a 6400-block radius, 32-block columns and 64-block layers.
            let from = origin.map(|v| v.floor() as i32);
            let allowed = |name: &str| self.biome_matches(&biome, name);
            let search = sunrise_world::worldgen::generator::BiomeSearch {
                allowed: &allowed,
                origin: from,
                radius: 6400,
                horizontal: 32,
                vertical: 64,
                min_y: lp.common.lv.world.bottom_y(),
                max_y: lp.common.lv.world.top_y() - 1,
            };
            let found = lp
                .common
                .lv
                .end
                .locator()
                .and_then(|t| t.find_closest_biome(&search));
            let Some((name, p)) = found else {
                return Err(CommandError::new(Text::tr(
                    "commands.locate.biome.not_found",
                    &[&biome],
                )));
            };
            let d2 = [p[0] - from[0], p[1] - from[1], p[2] - from[2]]
                .map(|d| f64::from(d) * f64::from(d))
                .iter()
                .sum::<f64>();
            let shown = if biome.starts_with('#') {
                format!("{biome} ({name})")
            } else {
                biome.clone()
            };
            let link = Text::teleport_link(p[0], Some(p[1]), p[2]);
            let distance = (d2 as f32).sqrt().floor() as i32;
            self.feedback(
                lp,
                Text::translate(
                    "commands.locate.biome.success",
                    &[
                        Text::literal(shown),
                        link,
                        Text::literal(distance.to_string()),
                    ],
                ),
            );
            return Ok(distance);
        }
        let Some(Arg::Resource(s)) = ctx.get("structure").cloned() else {
            return Ok(0);
        };
        let names = self.structure_names(&s);
        let from = origin.map(|v| v.floor() as i32);
        let found = lp
            .common
            .lv
            .end
            .locator()
            .and_then(|t| t.locate(&names, from, 100));
        let Some((name, p)) = found else {
            return Err(CommandError::new(Text::tr(
                "commands.locate.structure.not_found",
                &[&s],
            )));
        };
        let link = Text::teleport_link(p[0], None, p[2]);
        let (dx, dz) = (f64::from(p[0] - from[0]), f64::from(p[2] - from[2]));
        let distance = (dx * dx + dz * dz).sqrt().floor() as i32;
        let shown = if s.starts_with('#') {
            format!("{s} ({name})")
        } else {
            name
        };
        self.feedback(
            lp,
            Text::translate(
                "commands.locate.structure.success",
                &[
                    Text::literal(shown),
                    link,
                    Text::literal(distance.to_string()),
                ],
            ),
        );
        Ok(distance)
    }
    /// The structures `LocateCommand.locateStructure` searches for: an id, or
    /// a `#tag`'s members.
    pub(in crate::game) fn structure_names(&self, structure: &str) -> Vec<String> {
        match structure.strip_prefix('#') {
            Some(tag) => self.structure_tag(tag),
            None => vec![structure.to_owned()],
        }
    }
    /// The structures of a `worldgen/structure` tag, nested tags expanded.
    pub fn structure_tag(&self, tag: &str) -> Vec<String> {
        self.tag_entries("worldgen/structure", tag)
    }
    /// ListPlayersCommand: every online player in join order (a single-player
    /// owner is one of them), with the count and the max.
    pub(in crate::game::server_side) fn cmd_list(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
    ) -> R<i32> {
        let players: Vec<(u128, String)> = self
            .server
            .lan
            .iter()
            .flat_map(|h| h.hub.online_players())
            .map(|g| (g.uuid, g.name.clone()))
            .collect();
        let max = self
            .server
            .lan
            .as_ref()
            .map_or(sunrise_sim::lan::MAX_PLAYERS, |h| {
                h.hub.lan.shared.max_players()
            });
        let uuids = ctx.has("uuids");
        let mut names = Text::empty();
        for (k, (uuid, name)) in players.iter().enumerate() {
            if k > 0 {
                // ComponentUtils.formatList: gray commas.
                names.push(Text::colored(", ", text::GRAY));
            }
            if uuids {
                names.push(Text::translate(
                    "commands.list.nameAndId",
                    &[
                        Text::literal(name.as_str()),
                        Text::literal(sunrise_protocol::crypto::uuid_string(*uuid)),
                    ],
                ));
            } else {
                names.push(self.common.player_text(name, *uuid));
            }
        }
        let count = players.len();
        self.feedback_unbroadcast(
            lp,
            Text::translate(
                "commands.list.players",
                &[
                    Text::literal(count.to_string()),
                    Text::literal(max.to_string()),
                    names,
                ],
            ),
        );
        Ok(count as i32)
    }
    /// MessageArgument: `@p`-style selectors in a message become names.
    pub(in crate::game) fn expand_selectors(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        raw: &str,
    ) -> Text {
        // MessageArgument uses the literal before the first selector as the component root.
        let mut out: Option<Text> = None;
        let mut pending = String::new();
        let mut rest = raw;
        while let Some(at) = rest.find('@') {
            pending.push_str(&rest[..at]);
            let mut reader = Reader::new(&rest[at..]);
            match (sunrise_command::ArgType::Entity {
                single: false,
                players: false,
            })
            .parse(&mut reader, &self.common.ui.registries)
            {
                Ok(Arg::Entity(s)) if reader.cursor > 1 => {
                    let found = self.select(lp, &s);
                    let text =
                        out.get_or_insert_with(|| Text::literal(std::mem::take(&mut pending)));
                    if !pending.is_empty() {
                        text.push(std::mem::take(&mut pending));
                    }
                    for (i, t) in found.iter().enumerate() {
                        if i > 0 {
                            text.push(", ");
                        }
                        text.push(self.target_name(lp, *t));
                    }
                    rest = &rest[at + reader.cursor..];
                }
                _ => {
                    pending.push('@');
                    rest = &rest[at + 1..];
                }
            }
        }
        pending.push_str(rest);
        match out {
            None => Text::literal(pending),
            Some(mut text) => {
                if !pending.is_empty() {
                    text.push(pending);
                }
                text
            }
        }
    }
}

/// Split at a separator outside brackets, braces and quotes.
pub(in crate::game) fn split_top_level(s: &str, sep: char) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut quote, mut escaped, mut start) = (0i32, None::<char>, false, 0);
    for (i, ch) in s.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            c if c == sep && depth == 0 => {
                out.push(&s[start..i]);
                start = i + ch.len_utf8();
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

/// The names `native_difficulty_changed` hears for a change from `from` to
/// `to`: the four difficulties of `options.difficulty.*`, the index kept in
/// range as the command and the options keep it.
pub(in crate::game) fn difficulty_names(from: u8, to: u8) -> (&'static str, &'static str) {
    (
        DIFFICULTIES[usize::from(from) & 3],
        DIFFICULTIES[usize::from(to) & 3],
    )
}

#[cfg(test)]
pub(in crate::game) mod difficulty_tests {
    use super::difficulty_names;

    #[test]
    fn a_difficulty_change_names_both_ends() {
        assert_eq!(difficulty_names(0, 3), ("peaceful", "hard"));
        assert_eq!(difficulty_names(2, 1), ("normal", "easy"));
        // The four difficulties are the only indexes the command and the
        // options keep; an index outside them still names one.
        assert_eq!(difficulty_names(7, 4), ("hard", "peaceful"));
    }
}

#[cfg(test)]
pub(in crate::game) mod summon_tests {
    #[test]
    fn a_summoned_entity_is_named_from_its_own_namespace() {
        use super::entity_name_key;
        assert_eq!(
            entity_name_key("minecraft:snowball"),
            "entity.minecraft.snowball"
        );
        assert_eq!(entity_name_key("ruby:bolt"), "entity.ruby.bolt");
        assert_eq!(entity_name_key("ruby:spell/bolt"), "entity.ruby.spell.bolt");
    }
}

#[cfg(test)]
pub(in crate::game) mod look_at_tests {
    use super::Target;

    #[test]
    fn look_at_entity_form_names_any_entity_by_its_id() {
        for t in [
            Target::Mob(7),
            Target::Item(7),
            Target::Orb(7),
            Target::Projectile(7),
            Target::Boat(7),
            Target::Cart(7),
            Target::Crystal(7),
            Target::Dragon(7),
            Target::Tnt(7),
            Target::Cushion(7),
            Target::Falling(7),
            Target::Rocket(7),
            Target::Trident(7),
            Target::Spawner(7),
            Target::Cloud(7),
            Target::Bolt(7),
            Target::Eye(7),
        ] {
            assert_eq!(t.non_player_entity_id(), Some(7), "{t:?}");
        }
        // Players are the hub's to name; a dragon part's id is no entity id.
        assert_eq!(Target::Player.non_player_entity_id(), None);
        assert_eq!(Target::Guest(3).non_player_entity_id(), None);
        assert_eq!(Target::Mob(u32::MAX - 4096).non_player_entity_id(), None);
    }
}

#[cfg(test)]
pub(in crate::game) mod percent_f_tests {
    use super::percent_f;

    #[test]
    fn rounds_the_shortest_decimal_half_up_like_java() {
        // WorldBorderCommand: "%.1f" distance, "%.2f" buffer, "%.0f" size.
        assert_eq!(percent_f(10.35, 1), "10.4");
        assert_eq!(percent_f(5.125, 2), "5.13");
        assert_eq!(percent_f(10.5, 0), "11");
        assert_eq!(percent_f(2.5, 0), "3");
        // TeleportCommand.formatDouble: "%f".
        assert_eq!(percent_f(0.1234565, 6), "0.123457");
        assert_eq!(percent_f(-1.005, 2), "-1.01");
        assert_eq!(percent_f(3.0, 2), "3.00");
    }
}

#[cfg(test)]
pub(in crate::game) mod query_feedback_tests {}

#[cfg(test)]
pub(in crate::game) mod forced_respawn_tests {

    #[test]
    #[ignore = "daily"]
    fn overworld_spawnpoint_is_validated_at_both_player_blocks() {
        use crate::game::{native_guest_turn_tests::with_guests, respawn_anchor::RespawnConfig};
        use sunrise_level::chunk::Chunk;

        mod_platform::testing::with_mods(Vec::new().into(), || {
            with_guests(|game| {
                game.with_turn(|game, lp| {
                    use sunrise_gameplay_common::game::{
                        chat_common::ChatCommonGameExt1 as _,
                        commands_common::CommandsCommonGameExt2 as _,
                    };
                    use sunrise_sim::lan::PlayerBodies as _;
                    game.build_registries();
                    for x in -2..=2 {
                        for z in -2..=2 {
                            lp.lv
                                .streaming
                                .insert_remote(&mut lp.common.lv.world, Chunk::empty(x, z));
                        }
                    }
                    game.level.world_spawn = Some([0, 80, 0]);
                    game.level.world_spawn_angle = [-30.0, -5.0];
                    let registry = game.pack.assets.registry;
                    let air = registry.default_state("minecraft:air").unwrap();
                    // Liquid is a block property: aquatic plants such as kelp still permit
                    // a forced point, while a bubble column does not, at feet or head.
                    for (block, allowed) in [
                        ("air", true),
                        ("water", false),
                        ("lava", false),
                        ("bubble_column", false),
                        ("kelp", true),
                        ("stone", false),
                    ] {
                        let state = registry
                            .default_state(&format!("minecraft:{block}"))
                            .unwrap();
                        for height in [0, 1] {
                            lp.common.lv.world.set(5, 64, 5, air).unwrap();
                            lp.common.lv.world.set(5, 65, 5, air).unwrap();
                            lp.common.lv.world.set(5, 64 + height, 5, state).unwrap();
                            assert!(game.as_console(lp, |g, lp| {
                                g.run_command(lp, "spawnpoint guest12 5 64 5 45 10")
                            }));
                            let config = game
                                .command_guest_read(lp, 12)
                                .unwrap()
                                .mode
                                .respawn_saved
                                .and_then(RespawnConfig::from_saved)
                                .unwrap();
                            assert!(config.forced);
                            assert_eq!(config.pos, [5, 64, 5]);
                            let key = game.command_guest(12).unwrap().player;
                            let mut records =
                                crate::game::server_side::players::ServerPlayers::at_rest(
                                    &mut game.server.players,
                                );
                            let mut body = records.body_parts(key).unwrap();
                            body.death.dead = true;
                            body.body.set_health(0.0);
                            game.guest_respawn(lp, 12);
                            let guest = game.command_guest_read(lp, 12).unwrap();
                            assert!(!guest.body.death.dead, "{block} at height {height}");
                            assert_eq!(
                                guest.mode.respawn_saved.is_some(),
                                allowed,
                                "{block} at height {height}"
                            );
                            assert_eq!(game.level.world_spawn, Some([0, 80, 0]));
                            if allowed {
                                assert_eq!(guest.position(), [5.5, 64.1, 5.5]);
                                assert_eq!([guest.body.yaw, guest.body.pitch], [45.0, 10.0]);
                            } else {
                                // The missing point must not supply the fallback's facing.
                                assert_eq!([guest.body.yaw, guest.body.pitch], [-30.0, -5.0]);
                                assert_eq!(game.level.world_spawn_angle, [-30.0, -5.0]);
                            }
                        }
                    }
                })
            });
        });
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::SharedGameExt1 as _;
