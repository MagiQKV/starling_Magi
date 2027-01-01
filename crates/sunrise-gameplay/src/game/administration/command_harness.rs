//! Headless command runner for `tools/test_command_exec_parity.py`: with
//! `SUNRISE_COMMAND_SCRIPT` and `SUNRISE_COMMAND_OUTPUT` set, the opened world
//! runs on its server thread with a connected, headless client. Each script
//! line is a JSON operation: `cmd` runs a
//! command as the player (Commands.performPrefixedCommand) and records every
//! system message it produced, as styled spans, with the results reported to
//! the player's `CommandResultCallback`; `tick` advances the game; `settle`
//! waits until the terrain and entities around the player are loaded;
//! `use_item` dispatches the main-hand server packet; `map_state` reads saved map metadata;
//! `use_block` uses the main hand at a block top;
//! `break` destroys a block as the server player; `portal` sends the player
//! through the nether portal it stands in; `falling` counts physical falling
//! blocks by dimension, block and gravity.
use crate::game::ServerGame;
use crate::game::server_side::admission::{ArgumentUse, DimArg, HarnessText, LevelChoice};
use crate::game::server_side::levels::LevelId;
use serde_json::{Value, json};
use std::{
    path::Path,
    time::{Duration, Instant},
};
use sunrise_game_data::{Result, text::Text};
use sunrise_gameplay_common::game::LevelAccess as _;
use sunrise_sim::save::root::RelPath;

/// A message's structured component as `ComponentSerialization.CODEC` writes it.
pub fn canonical_component(text: &Text) -> Value {
    sunrise_game_data::scoreboard::canonical_component(&text.component())
}

/// A message as `[text, style]` runs with adjacent equal styles merged; the
/// style lists colour, bold, italic, underlined, strikethrough, obfuscated
/// and the suggested command.
pub fn spans(text: &Text) -> Value {
    let mut out: Vec<(String, Value)> = Vec::new();
    for span in &text.spans {
        if span.text.is_empty() {
            continue;
        }
        let s = &span.style;
        let style = json!([
            s.color,
            s.bold == Some(true),
            s.italic == Some(true),
            s.underlined == Some(true),
            s.strikethrough == Some(true),
            s.obfuscated == Some(true),
        ]);
        match out.last_mut() {
            Some((t, last)) if *last == style => t.push_str(&span.text),
            _ => out.push((span.text.clone(), style)),
        }
    }
    Value::Array(out.into_iter().map(|(t, s)| json!([t, s])).collect())
}

/// A raw-JSON integer as Java's `Long::parseLong` reads it: serde_json keeps `-0` as -0.0, so negative zero is 0.
fn json_i64(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| {
        value
            .as_f64()
            .filter(|n| *n == 0.0 && n.is_sign_negative())
            .map(|_| 0)
    })
}

/// A one-position op's `pos`: three integers in the half-open ±30,000,000 horizontal bounds.
fn op_pos(op: &Value) -> Result<[i32; 3]> {
    let axes = op
        .get("pos")
        .and_then(Value::as_array)
        .filter(|axes| axes.len() == 3)
        .ok_or("op: `pos` must be three integers")?;
    let mut out = [0; 3];
    for (slot, axis) in out.iter_mut().zip(axes) {
        let value = json_i64(axis).ok_or("op: `pos` must be three integers")?;
        *slot = i32::try_from(value).map_err(|_| "op: `pos` coordinate out of range")?;
    }
    let [x, _, z] = out;
    if !(-30_000_000..30_000_000).contains(&x) || !(-30_000_000..30_000_000).contains(&z) {
        return Err("op: `pos` outside level bounds".into());
    }
    Ok(out)
}

/// A random-tick target: inside the level's build height and an already loaded chunk.
fn tick_target(at: [i32; 3], min_y: i32, max_y: i32, loaded: bool) -> Result<()> {
    if !(min_y..max_y).contains(&at[1]) {
        return Err("op: `pos` outside level build height".into());
    }
    if !loaded {
        return Err("op: `pos` is in an unloaded chunk".into());
    }
    Ok(())
}

/// A repeat op's `n`: default 1, else an integer in 0..=4096 (the same bound both sides).
fn op_repeat(op: &Value) -> Result<u32> {
    let Some(value) = op.get("n") else {
        return Ok(1);
    };
    let n = json_i64(value).ok_or("op: `n` must be an integer")?;
    if !(0..=4096).contains(&n) {
        return Err("op: `n` outside 0..=4096".into());
    }
    Ok(n as u32)
}

/// A boolean op field: absent means `default`; anything but a JSON boolean is an error.
fn op_flag(op: &Value, key: &str, default: bool) -> Result<bool> {
    match op.get(key) {
        None => Ok(default),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(format!("op: `{key}` must be a boolean").into()),
    }
}

impl ServerGame<'_> {
    /// The owner's authoritative body and level, using the same swaps as a
    /// server command. Always put them back, also when a script operation fails.
    fn harness_owner<T>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> Result<T>,
    ) -> Result<T> {
        let owner = self
            .server
            .serving
            .as_ref()
            .ok_or("command harness: not a server")?
            .owner;
        let host = self.server.lan.as_ref().ok_or("command harness: no hub")?;
        let guest = host.hub.guests.iter().find(|g| g.uuid == owner && g.placed);
        let Some(guest) = guest else {
            return Err("command harness: owner is not connected".into());
        };
        let (conn, theirs, back) = (guest.conn, guest.dimension.clone(), lp.common.lv.dim());
        let level = super::Dim::try_from_id(&theirs)
            .and_then(|dim| LevelId::loaded(lp, self, dim))
            .ok_or_else(|| format!("command harness: the owner's level {theirs} is not loaded"))?;
        self.run_in_level(lp, level, |g, lp| -> Result<T> {
            let Some(result) = g.with_player_swap(lp, conn, back, f) else {
                return Err("command harness: owner is already acting".into());
            };
            if let Some(host) = g.server.lan.as_mut() {
                let players = crate::game::server_side::players::ServerPlayersRef::new(
                    &g.server.players,
                    &lp.common.pl,
                    &lp.pl,
                );
                host.hub.sync_all_effects(&players);
            }
            g.run_level_teleports(lp);
            result
        })
        .map_err(|e| format!("command harness: could not enter {theirs}: {e}"))?
    }

    /// `in_owner_level` for a harness op: a level that cannot be entered is the op's error.
    fn harness_in_owner_level<T>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        f: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> Result<T>,
    ) -> Result<T> {
        self.in_owner_level(lp, f)
            .map_err(|e| format!("command harness: owner level not entered: {e}"))?
    }

    /// The connected owner's authoritative block/crafting menu, without
    /// client prediction. Only its own slots are counted (not the inventory).
    fn harness_owner_menu(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Result<(u32, usize, i32)> {
        let owner = self
            .server
            .serving
            .as_ref()
            .ok_or("menu state: no server")?
            .owner;
        self.harness_in_owner_level(lp, |g, lp| {
            let host = g.server.lan.as_ref().ok_or("menu state: no hub")?;
            let guest = host
                .hub
                .guests
                .iter()
                .find(|p| p.uuid == owner && p.placed)
                .ok_or("menu state: owner is not connected")?;
            if let Some(menu) = &guest.menu {
                return Ok((guest.conn, menu.size, menu.window));
            }
            if let Some((window, _, menu, _)) = g
                .guest_menus(lp, guest.conn)
                .and_then(|p| p.crafting.table.as_ref())
            {
                return Ok((guest.conn, menu.slot_count() - 36, *window));
            }
            if let Some(station) = g
                .guest_menus(lp, guest.conn)
                .and_then(|p| p.station.as_ref())
            {
                return Ok((guest.conn, station.menu.slot_count() - 36, station.window));
            }
            Ok((guest.conn, 0, 0))
        })
    }

    /// The player's portal process finished in the nether portal it stands
    /// in (the oracle's player is not ticked, so neither is the wait).
    fn harness_portal(&mut self, lp: &mut crate::game::server_side::ServerTurn) -> Result<()> {
        let (conn, plan) = self.harness_owner(lp, |g, lp| {
            let p = lp
                .common
                .pl
                .player
                .as_ref()
                .ok_or("command harness: portal without a player")?;
            let entry = sunrise_core::position::BlockPos::containing(p.position);
            let block = lp.common.lv.world.block(entry.x, entry.y, entry.z);
            if &*g.res.facts().get(block).name != "minecraft:nether_portal" {
                return Err("command harness: the player is not in a nether portal".into());
            }
            let plan = g.portal_plan(
                lp,
                entry,
                p.position,
                p.dimensions.width,
                p.dimensions.height,
                true,
            );
            Ok((
                g.server
                    .players
                    .actor_conn()
                    .ok_or("command harness: no acting owner")?,
                plan,
            ))
        })?;
        // Start travel after the turn restores the owner's body to the hub.
        // Otherwise the turn would overwrite the hub record updated by change_level.
        self.harness_in_owner_level(lp, |g, lp| {
            if g.server.lan.is_none() {
                return Err("command harness: no hub".into());
            }
            g.start_server_trip(lp, conn, plan.dim, Some(plan));
            Ok(())
        })
    }
    /// Load terrain until the player stands in lit chunks.
    fn harness_settle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        deadline: Instant,
        required: Option<&Value>,
    ) -> Result<()> {
        let required_chunks = match required.and_then(Value::as_array) {
            Some(chunks) => {
                let mut parsed = Vec::with_capacity(chunks.len());
                for chunk in chunks {
                    let (x, z) = chunk[0]
                        .as_i64()
                        .zip(chunk[1].as_i64())
                        .ok_or("command harness: malformed chunk coordinate in required_chunks")?;
                    parsed.push((x as i32, z as i32));
                }
                Some(parsed)
            }
            None => None,
        };
        loop {
            self.server_update_world(lp);
            // The oracle's settle takes its tickets at once (getChunk runs the
            // DistanceManager updates); a tick would refresh these too, but a
            // settle runs none, and `/execute if loaded` reads them.
            self.update_chunk_tickets(lp);
            if let Some(p) = lp.common.pl.player.as_ref() {
                let (cx, cz) = (
                    (p.position.x.floor() as i32) >> 4,
                    (p.position.z.floor() as i32) >> 4,
                );
                // Finish requested terrain before inspecting it, so worker
                // timing cannot change which command positions are loaded.
                if (std::env::var_os("SUNRISE_HARNESS_TERRAIN_ONLY").is_some()
                    || !lp.lv.streaming.busy())
                    && match required_chunks.as_deref() {
                        None => (-1..=1)
                            .all(|dz| (-1..=1).all(|dx| lp.lv.streaming.is_lit(cx + dx, cz + dz))),
                        Some(chunks) => chunks.iter().all(|&(x, z)| {
                            lp.lv.streaming.is_lit(x, z)
                                && lp.common.lv.world.chunks.contains_key(&(x, z))
                        }),
                    }
                {
                    if let Some(chunks) = required_chunks.as_deref() {
                        let levels = lp.lv.chunk_ticking.tickets.levels();
                        let not_ticking: Vec<(i32, i32)> = chunks
                            .iter()
                            .copied()
                            .filter(|&(x, z)| !levels.entity_ticking(x, z))
                            .collect();
                        if !not_ticking.is_empty() {
                            return Err(format!(
                                "command harness: required chunks are not entity-ticking: {not_ticking:?}"
                            )
                            .into());
                        }
                    }
                    // The oracle's settle also waits for the entities saved
                    // in those chunks (areEntitiesActuallyLoadedAndTicking):
                    // after a dimension change they come back from the save.
                    self.spawn_loaded_entities(lp);
                    lp.common.lv.world.entities_pending.clear();
                    return Ok(());
                }
            }
            if std::env::var_os("SUNRISE_HARNESS_DEBUG").is_some() {
                eprintln!(
                    "settle: player {:?} center {:?} chunks {} pending {}",
                    lp.common.pl.player.as_ref().map(|p| p.position),
                    lp.lv.streaming.center,
                    lp.common.lv.world.chunks.len(),
                    lp.lv.streaming.pending()
                );
            }
            if Instant::now() > deadline {
                return Err("command harness: terrain did not load".into());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    /// Stream until idle and every block-ticking spawn candidate is a ticking chunk.
    #[cfg(feature = "state-digest")]
    fn harness_settle_ticking(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        deadline: Instant,
    ) -> Result<()> {
        loop {
            self.lan_update_streaming(lp);
            self.server_update_world(lp);
            self.update_chunk_tickets(lp);
            let level = &mut *lp.lv;
            let world = &lp.common.lv.world;
            let tickets = &mut level.chunk_ticking.tickets;
            let levels = tickets.levels();
            let waiting = tickets
                .spawn_candidates()
                .filter(|c| {
                    levels.loaded_ticking(c.x, c.z) && !super::ticking_chunk(world, c.x, c.z)
                })
                .count();
            if waiting == 0 && !lp.lv.streaming.busy() {
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err(format!(
                    "command harness: {waiting} block-ticking spawn candidates are not ticking chunks"
                )
                .into());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    pub(in crate::game::server_side) fn run_command_harness(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        script: &Path,
        output: &Path,
    ) -> Result<()> {
        let deadline = Instant::now()
            + Duration::from_secs(
                std::env::var("SUNRISE_HARNESS_TIMEOUT")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(600),
            );
        // Join/configuration uses the normal hub, but never advances the world.
        while !self
            .server
            .lan
            .as_ref()
            .is_some_and(|h| h.hub.guests.iter().any(|g| g.placed && g.loaded))
        {
            self.tick_server(lp, true)?;
            if Instant::now() > deadline {
                return Err("command harness: owner did not connect".into());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        self.harness_owner(lp, |g, lp| g.harness_settle(lp, deadline, None))?;
        if let Some(path) = std::env::var_os("SUNRISE_FISHING_TICK_REFERENCE") {
            let rows = self.harness_owner(lp, |g, lp| Ok(g.fishing_tick_reference(lp)))?;
            std::fs::write(path, serde_json::to_vec(&rows)?)?;
        }
        if let Some(path) = std::env::var_os("SUNRISE_FISHING_BOBBING_REFERENCE") {
            let rows = self.harness_owner(lp, |g, lp| Ok(g.fishing_bobbing_reference(lp)))?;
            std::fs::write(path, serde_json::to_vec(&rows)?)?;
        }
        if let Some(path) = std::env::var_os("SUNRISE_FISHING_FALLBACK_REFERENCE") {
            let rows = self.harness_owner(lp, |g, lp| Ok(g.fishing_fallback_reference(lp)))?;
            std::fs::write(path, serde_json::to_vec(&rows)?)?;
        }
        let mut out = String::new();
        #[cfg(feature = "state-digest")]
        let mut transcript: Option<super::state_transcript::TranscriptWriter> = None;
        #[cfg(feature = "state-digest")]
        let mut script_line = 0usize;
        let script_text = std::fs::read_to_string(script)?;
        for line in script_text.lines() {
            #[cfg(feature = "state-digest")]
            {
                script_line += 1;
            }
            // java-string: harness script text, not vanilla
            if line.trim().is_empty() {
                continue;
            }
            let op: Value = serde_json::from_str(line)?;
            match op["op"].as_str().unwrap_or("") {
                #[cfg(feature = "state-digest")]
                "state_transcript" => {
                    let enabled = op["on"]
                        .as_bool()
                        .ok_or("state_transcript: missing boolean `on`")?;
                    if enabled && transcript.is_none() {
                        self.harness_owner(lp, |g, lp| g.harness_settle_ticking(lp, deadline))?;
                        transcript = Some(super::state_transcript::TranscriptWriter::open(
                            self,
                            script_text.as_bytes(),
                        )?);
                    }
                    if let Some(writer) = transcript.as_mut() {
                        writer.set_enabled(enabled)?;
                    }
                }
                "cmd" => {
                    let command = op["cmd"].as_str().unwrap_or("");
                    self.server.chat_capture = Some(Vec::new());
                    self.server.cmds.0.results = Some(Vec::new());
                    let earlier = self.common.adv.announced.len();
                    self.server.cmds.0.broadcast_announced = earlier;
                    self.harness_owner(lp, |g, lp| {
                        let cmd = command.strip_prefix('/').unwrap_or(command);
                        if op["source"].as_str() == Some("console") {
                            let source = super::commands::execute::Source {
                                silent: false,
                                ..g.server_source_in(lp, lp.common.lv.dim())
                            };
                            g.with_command_source(source, |g| {
                                g.as_console(lp, |g, lp| g.run_command(lp, cmd));
                            });
                        } else {
                            g.as_console(lp, |g, lp| g.run_command(lp, cmd));
                        }
                        Ok(())
                    })?;
                    // What the command's own `broadcastChanges` earned is announced
                    // before its feedback, as a guest's command sends it
                    // (`announce_guest_advancements`); the rest is left for the tick.
                    let earned: Vec<_> = {
                        let len = self.common.adv.announced.len();
                        let end = self
                            .server
                            .cmds
                            .0
                            .broadcast_announced
                            .clamp(earlier.min(len), len);
                        self.common
                            .adv
                            .announced
                            .drain(earlier.min(len)..end)
                            .collect()
                    };
                    if let Some(host) = self.server.lan.as_mut() {
                        for text in &earned {
                            host.hub
                                .system_message(sunrise_sim::lan::data::component_nbt(
                                    &text.component(),
                                ));
                        }
                    }
                    let mut messages = earned;
                    messages.extend(self.server.chat_capture.take().unwrap_or_default());
                    let results = self.server.cmds.0.results.take().unwrap_or_default();
                    if op["record"].as_bool() != Some(false) || op["trace"].as_bool() == Some(true)
                    {
                        let mut record = json!({
                            "cmd": command,
                            "messages": messages.iter().map(spans).collect::<Vec<_>>(),
                            "results": results.iter().map(|(s, v)| json!([s, v])).collect::<Vec<_>>(),
                        });
                        if op["components"].as_bool() == Some(true) {
                            record["components"] =
                                Value::Array(messages.iter().map(canonical_component).collect());
                        }
                        if op["trace"].as_bool() == Some(true) {
                            eprintln!("command trace: {record}");
                        }
                        if op["record"].as_bool() != Some(false) {
                            out.push_str(&record.to_string());
                            out.push('\n');
                        }
                    }
                    #[cfg(feature = "state-digest")]
                    if let Some(writer) = transcript.as_mut() {
                        writer.record_point(lp, self, script_line, false)?;
                    }
                }
                "mob_damage_state" => {
                    if let Some(seed) = op["level_seed"].as_i64() {
                        *lp.common.lv.world.random.get_mut() =
                            sunrise_core::random::LevelRandom::for_level(
                                sunrise_core::random::LegacyRandom::new(seed),
                            );
                    }
                    let uuid = u128::from_str_radix(
                        &op["uuid"]
                            .as_str()
                            .ok_or("mob damage state: missing UUID")?
                            .replace('-', ""),
                        16,
                    )?;
                    let Some(super::commands::Target::Mob(id)) = self.target_by_uuid(lp, uuid)
                    else {
                        return Err("mob damage state: missing loaded mob".into());
                    };
                    if !op["start_sleeping"].is_null() {
                        let bed: [i32; 3] = serde_json::from_value(op["start_sleeping"].clone())?;
                        let epoch = self
                            .common
                            .native_lifecycle
                            .epoch()
                            .ok_or("sleep fixture: no level")?;
                        let entity_id =
                            mod_api::EntityId::new(id).ok_or("sleep fixture: bad entity id")?;
                        let mob = mod_api::LivingRef::new(mod_api::EntityRef::new(
                            epoch,
                            entity_id,
                            mod_api::Incarnation::ENTITY,
                        ));
                        if !self.living_start_sleeping(lp, mob, bed) {
                            return Err("sleep fixture: villager did not start sleeping".into());
                        }
                    }
                    let key = entity_key_of(&lp.common.lv.store, id)
                        .ok_or("mob damage state: missing row")?;
                    let base = lp
                        .common
                        .lv
                        .store
                        .base(key)
                        .ok_or("mob damage state: missing row")?;
                    let position = base.position();
                    let mob = lp
                        .common
                        .lv
                        .bodies
                        .mobs
                        .get_mut(key)
                        .ok_or("mob damage state: missing row")?;
                    let health = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                        .ok_or("mob damage state: missing row")?
                        .health();
                    if let Some(seed) = op["no_action_time"].as_i64() {
                        mob.ai.no_action_time = i32::try_from(seed)?;
                    }
                    let state = json!({
                        "no_action_time": mob.ai.no_action_time,
                        "cooldown": mob.invulnerable,
                        "hurt_time": mob.hurt_time,
                        "health": format!("{:08x}", health.to_bits()),
                        "sleeping": mob.pose() == mod_api::Pose::Sleeping,
                        "position": position.components().map(|v| format!("{:016x}", v.to_bits())),
                        "rotation": ([base.yaw, base.pitch].map(|v| format!("{:08x}", v.to_bits()))),
                    });
                    out.push_str(&json!({"cmd": op["label"], "state": state}).to_string());
                    out.push('\n');
                }
                "projectile_saved_type" => {
                    let uuid = u128::from_str_radix(
                        &op["uuid"]
                            .as_str()
                            .ok_or("projectile type: missing UUID")?
                            .replace('-', ""),
                        16,
                    )?;
                    let state = self.harness_owner(lp, |g, lp| {
                        let Some(super::commands::Target::Projectile(id)) =
                            g.target_by_uuid(lp, uuid)
                        else {
                            return Err("projectile type: missing loaded projectile".into());
                        };
                        let actual = entity_uuid_of(&lp.common.lv.store, id)
                            .ok_or("projectile type: missing actual UUID")?;
                        if sunrise_sim::lan::playerdata::ints_uuid(actual) != uuid {
                            return Err("projectile type: UUID mismatch".into());
                        }
                        let key = entity_key_of(&lp.common.lv.store, id)
                            .ok_or("projectile type: missing model")?;
                        let base = lp
                            .common
                            .lv
                            .store
                            .base(key)
                            .ok_or("projectile type: missing model")?;
                        let pos = base.position();
                        let p = lp
                            .common
                            .lv
                            .bodies
                            .projectiles
                            .get(key)
                            .ok_or("projectile type: missing model")?;
                        // Read the live save adapter's type, not the generic selector alias.
                        // No Duration value is supplied by this admission observation.
                        let saved = sunrise_sim::entity_nbt::arrow_to_nbt(
                            p,
                            base,
                            None,
                            None,
                            None,
                            g.res.items(),
                        )
                        .ok_or("projectile type: not an actual arrow")?;
                        Ok(
                            json!({"uuid":actual,"kind":sunrise_sim::entity_nbt::kind(&saved)
                            .ok_or("projectile type: missing saved type")?,
                            "pos":[pos.x,pos.y,pos.z],"no_gravity":p.no_gravity}),
                        )
                    })?;
                    out.push_str(&json!({"cmd":format!("#projectile_saved_type {}",op["label"].as_str().unwrap_or("")),
                        "messages":[],"results":[],"state":state}).to_string());
                    out.push('\n');
                }
                "raid_state" => {
                    let state = self.harness_owner(lp, |g, lp| g.raid_fixture_state(lp, &op))?;
                    let row = json!({"cmd":format!("#raid_state {} {}",op["label"].as_str().unwrap_or(""),op["id"]),
                        "messages":[],"results":[],"state":state});
                    out.push_str(&row.to_string());
                    out.push('\n');
                }
                "mob_anger" => {
                    // Synced-slot equality read from the entity store, not packet delivery.
                    let uuid = u128::from_str_radix(
                        &op["uuid"]
                            .as_str()
                            .ok_or("anger state: missing UUID")?
                            .replace('-', ""),
                        16,
                    )?;
                    let index = op["index"].as_u64().ok_or("anger state: missing index")? as u8;
                    let state = self.harness_owner(lp, |g, lp| {
                        let Some(super::commands::Target::Mob(id)) = g.target_by_uuid(lp, uuid)
                        else {
                            return Err("anger state: UUID is not a loaded mob".into());
                        };
                        let actual = entity_uuid_of(&lp.common.lv.store, id)
                            .ok_or("anger state: no saved UUID")?;
                        if sunrise_sim::lan::playerdata::ints_uuid(actual) != uuid {
                            return Err("anger state: UUID mismatch".into());
                        }
                        let lv = &lp.common.lv;
                        let key = entity_key_of(&lv.store, id)
                            .filter(|&key| lv.store.base(key).is_some_and(|b| !b.is_removed()))
                            .ok_or("anger state: missing live actor")?;
                        let alive = sunrise_sim::mobs::mob_synced_ref(&lv.store, key)
                            .is_some_and(|s| s.alive());
                        let m = lv
                            .bodies
                            .mobs
                            .get(key)
                            .filter(|_| alive)
                            .ok_or("anger state: missing live actor")?;
                        if Some(m.kind.id.as_str()) != op["kind"].as_str() {
                            return Err("anger state: wrong actor type".into());
                        }
                        let entry = sunrise_sim::store::synced::write::SyncedHost::read_plain(
                            &lv.store,
                            sunrise_sim::store::occupant::ServerOccupant::from(key),
                            index,
                        )
                        .ok_or("anger state: synced slot absent")?;
                        let sunrise_protocol::entity_data::Value::Long(value) = entry else {
                            return Err("anger state: synced value is not long".into());
                        };
                        Ok(json!({"uuid":actual,"kind":m.kind.id,"index":index,
                            "serializer":sunrise_protocol::entity_data::serializer::LONG,
                            "value":value,"game_time":g.level_data.game_time}))
                    })?;
                    out.push_str(
                        &json!({"cmd":format!("#mob_anger {}",op["label"].as_str().unwrap_or("")),
                        "messages":[],"results":[],"state":state})
                        .to_string(),
                    );
                    out.push('\n');
                }
                "server_distances" => {
                    let state = self.harness_owner(lp, |g, _lp| {
                        let hub = &g.server.lan.as_ref().ok_or("no connected hub")?.hub;
                        Ok([hub.config.view_distance, hub.config.simulation_distance])
                    })?;
                    out.push_str(
                        &json!({"cmd": "#server_distances", "messages": [],
                        "results": state.map(|n| json!([true, n]))})
                        .to_string(),
                    );
                    out.push('\n');
                }
                "chunk_ready" => {
                    let [x, z] =
                        std::array::from_fn(|i| op["chunk"][i].as_i64().unwrap_or(0) as i32);
                    #[cfg(feature = "state-digest")]
                    let check_entity_ticking = op["entity_ticking"].as_bool() == Some(true);
                    #[cfg(feature = "state-digest")]
                    let mut entity_ticking = false;
                    let state = self.harness_owner(lp, |_g, lp| {
                        let resident = lp.common.lv.world.chunks.contains_key(&(x, z));
                        #[cfg(feature = "state-digest")]
                        if check_entity_ticking {
                            entity_ticking = resident
                                && lp.lv.chunk_ticking.tickets.levels().entity_ticking(x, z);
                        }
                        Ok([
                            resident,
                            lp.lv.streaming.is_lit(x, z),
                            resident
                                && !lp
                                    .common
                                    .lv
                                    .world
                                    .loaded_entities
                                    .iter()
                                    .any(|chunk| chunk.key == (x, z)),
                        ])
                    })?;
                    #[cfg(feature = "state-digest")]
                    let results: Vec<Value> = if check_entity_ticking {
                        state
                            .into_iter()
                            .chain(std::iter::once(entity_ticking))
                            .map(|ready| json!([true, i32::from(ready)]))
                            .collect()
                    } else {
                        state
                            .map(|ready| json!([true, i32::from(ready)]))
                            .into_iter()
                            .collect()
                    };
                    #[cfg(not(feature = "state-digest"))]
                    let results = state.map(|ready| json!([true, i32::from(ready)]));
                    out.push_str(
                        &json!({"cmd": format!("#chunk_ready {x} {z}"), "messages": [],
                        "results": results})
                        .to_string(),
                    );
                    out.push('\n');
                }
                "wait_chunks" => {
                    let targets: Vec<(i32, i32)> = op["chunks"]
                        .as_array()
                        .ok_or("missing chunks")?
                        .iter()
                        .map(|p| {
                            (
                                p[0].as_i64().unwrap_or(0) as i32,
                                p[1].as_i64().unwrap_or(0) as i32,
                            )
                        })
                        .collect();
                    self.harness_owner(lp, |g, lp| {
                        loop {
                            g.server_update_world(lp);
                            // The oracle's `wait_chunks` ticks the chunk source (even while
                            // frozen, running `DistanceManager.runAllUpdates`); this poll runs
                            // no level tick, and `/execute if loaded` reads the refreshed levels.
                            g.update_chunk_tickets(lp);
                            g.spawn_loaded_entities(lp);
                            if targets.iter().all(|&(x, z)| {
                                lp.common.lv.world.chunks.contains_key(&(x, z))
                                    && lp.lv.streaming.is_lit(x, z)
                                    && !lp
                                        .common
                                        .lv
                                        .world
                                        .loaded_entities
                                        .iter()
                                        .any(|chunk| chunk.key == (x, z))
                            }) {
                                // The oracle waits for `areEntitiesLoaded` too.
                                lp.common.lv.world.entities_pending.clear();
                                break;
                            }
                            if Instant::now() > deadline {
                                return Err("initial target readiness timed out".into());
                            }
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        Ok(())
                    })?;
                }
                "weather_state" => {
                    // Saved state guards, separate from effective-weather predicates.
                    let state = self.harness_owner(lp, |g, _lp| {
                        let w = g.common.level_data.weather;
                        Ok([
                            i32::from(w.raining),
                            i32::from(w.thundering),
                            w.clear_time,
                            w.rain_time,
                            w.thunder_time,
                        ])
                    })?;
                    let record = json!({
                        "cmd": format!("#weather_state {}", op["label"].as_str().unwrap_or("")),
                        "messages": [],
                        "results": state.iter().map(|value| json!([true, value])).collect::<Vec<_>>(),
                    });
                    out.push_str(&record.to_string());
                    out.push('\n');
                }
                "mobs" => {
                    // Observe authoritative AI state without a control-socket race.
                    let record = self.harness_owner(lp, |g, lp| Ok(g.control_mobs(lp, 128.0)))?;
                    out.push_str(&record.to_string());
                    out.push('\n');
                }
                "player_loop" => {
                    #[cfg(feature = "state-digest")]
                    if transcript
                        .as_ref()
                        .is_some_and(super::state_transcript::TranscriptWriter::is_enabled)
                    {
                        return Err(
                            "player_loop is not permitted while state_transcript is enabled".into(),
                        );
                    }
                    let ticks = op["n"].as_u64().unwrap_or(1);
                    let count = |_g: &mut Self, lp: &mut crate::game::server_side::ServerTurn| {
                        Ok(lp
                            .common
                            .pl
                            .stats
                            .values
                            .get("minecraft:custom")
                            .and_then(|m| m.get("minecraft:play_time"))
                            .copied()
                            .unwrap_or(0))
                    };
                    let before = self.harness_owner(lp, count)?;
                    self.server.chat_capture = Some(Vec::new());
                    for _ in 0..ticks {
                        self.tick_server(lp, false)?;
                    }
                    let messages = self.server.chat_capture.take().unwrap_or_default();
                    let delta = self.harness_owner(lp, count)? - before;
                    if delta != ticks as i32 {
                        return Err(format!(
                            "player loop did not advance play_time: {delta}/{ticks}"
                        )
                        .into());
                    }
                    let record = json!({"cmd": format!("#player_loop {}",op["label"].as_str().unwrap_or("")), "messages": messages.iter().map(spans).collect::<Vec<_>>(), "results": [[true,delta]]});
                    out.push_str(&record.to_string());
                    out.push('\n');
                }
                "player_state" => {
                    let state = self.harness_owner(lp, |g, lp| {
                        let p = lp.common.pl.player.as_ref().ok_or("player state: no actor")?;
                        let mut loaded = Vec::new();
                        let mut done = std::collections::BTreeMap::new(); // LOOKUP
                        for a in g.adv.tree.list.iter().filter(|a| a.id.starts_with("h311:")) {
                            loaded.push(a.id.clone()); done.insert(a.id.clone(),lp.common.pl.adv_progress.done(a));
                        }
                        loaded.sort();
                        Ok(json!({"health":p.health.health(),"poison_ticks":lp.common.pl.potion_effects.list.iter().find(|e|e.id=="poison").map_or(0,|e|e.duration),"loaded":loaded,"done":done}))
                    })?;
                    let record = json!({"cmd":format!("#player_state {}",op["label"].as_str().unwrap_or("")),"messages":[],"results":[],"state":state});
                    out.push_str(&record.to_string());
                    out.push('\n');
                }
                "align_game_time" => {
                    #[cfg(feature = "state-digest")]
                    if transcript
                        .as_ref()
                        .is_some_and(super::state_transcript::TranscriptWriter::is_enabled)
                    {
                        return Err(
                            "align_game_time is not permitted while state_transcript is enabled"
                                .into(),
                        );
                    }
                    let target = op["target"]
                        .as_i64()
                        .ok_or("align_game_time: missing target")?;
                    let current =
                        self.harness_owner(lp, |g, _lp| Ok(g.common.level_data.game_time))?;
                    if current > target {
                        return Err("align_game_time: target is in the past".into());
                    }
                    for _ in current..target {
                        if Instant::now() > deadline {
                            return Err("align_game_time: deadline exceeded".into());
                        }
                        self.tick_server(lp, false)?;
                    }
                    if self.harness_owner(lp, |g, _lp| Ok(g.common.level_data.game_time))? != target
                    {
                        return Err("align_game_time: ticks did not reach the target".into());
                    }
                }
                "tick" => {
                    self.server.chat_capture = Some(Vec::new());
                    let paced_start = Instant::now();
                    for i in 0..op["n"].as_u64().unwrap_or(1) {
                        // The oracle's profile resolver answers at once; the
                        // game's asks the services (none here: they refuse at
                        // once) on a thread, which a tick can outrun.
                        let asked = Instant::now();
                        while self.profile_fetches_pending()
                            && asked.elapsed() < Duration::from_secs(10)
                        {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        #[cfg(feature = "state-digest")]
                        let tick_guard = transcript
                            .as_mut()
                            .and_then(|writer| writer.begin_tick(lp, self));
                        self.tick_server(lp, false)?;
                        #[cfg(feature = "state-digest")]
                        {
                            drop(tick_guard);
                            if let Some(writer) = transcript.as_mut() {
                                writer.record_point(lp, self, script_line, true)?;
                            }
                        }
                        if let Some(ms) = op["pace_ms"].as_u64() {
                            std::thread::sleep(
                                Duration::from_millis(ms * (i + 1))
                                    .saturating_sub(paced_start.elapsed()),
                            );
                        }
                    }
                    if op["pace_ms"].is_number() {
                        eprintln!(
                            "harness paced wait: {} ticks, {} ms",
                            op["n"],
                            paced_start.elapsed().as_millis()
                        );
                    }
                    let messages = self.server.chat_capture.take().unwrap_or_default();
                    if op["record"].as_bool() == Some(true) {
                        let record = json!({
                            "cmd": "#tick",
                            "messages": messages.iter().map(spans).collect::<Vec<_>>(),
                            "results": [],
                        });
                        out.push_str(&record.to_string());
                        out.push('\n');
                    }
                }
                "settle" => {
                    // Finish portal arrivals using connection-only passes too.
                    while !self.server.server_trips.is_empty() {
                        self.tick_server(lp, true)?;
                        if Instant::now() > deadline {
                            return Err("command harness: portal did not arrive".into());
                        }
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    self.harness_owner(lp, |g, lp| {
                        g.harness_settle(lp, deadline, op.get("required_chunks"))
                    })?;
                }
                "use_item" if op.get("sequence").is_some() => {
                    // Exercise the connected owner's normal server packet route.
                    let sequence = op["sequence"].as_i64().unwrap_or(0) as i32;
                    let yaw = op["yaw"].as_f64().unwrap_or(0.0) as f32;
                    let pitch = op["pitch"].as_f64().unwrap_or(0.0) as f32;
                    let owner = self
                        .server
                        .serving
                        .as_ref()
                        .ok_or("command harness: no server")?
                        .owner;
                    self.harness_in_owner_level(lp, |g, lp| -> Result<()> {
                        let conn = g
                            .server
                            .lan
                            .as_ref()
                            .and_then(|h| {
                                h.hub
                                    .guests
                                    .iter()
                                    .find(|guest| guest.uuid == owner && guest.placed)
                                    .map(|guest| guest.conn)
                            })
                            .ok_or("command harness: owner is not connected")?;
                        g.lan_guest_packet(
                            lp,
                            conn,
                            sunrise_protocol::packets::play::Serverbound::UseItem(
                                sunrise_protocol::packets::play::UseItem {
                                    hand: 0,
                                    yaw,
                                    pitch,
                                    sequence,
                                },
                            ),
                        );
                        let ack = g.server.lan.as_ref().is_some_and(|host| {
                            host.hub
                                .guest(conn)
                                .is_some_and(|guest| guest.ack_up_to.get() >= sequence)
                        });
                        if !ack {
                            return Err("command harness: UseItem was not acknowledged".into());
                        }
                        Ok(())
                    })?;
                }
                // Java produced the fixture file before this world was opened; map_state loads it.
                "crafter_max_map_fixture" => {}
                "boat_interact" => {
                    let uuid = u128::from_str_radix(
                        &op["uuid"]
                            .as_str()
                            .ok_or("boat click: missing UUID")?
                            .replace('-', ""),
                        16,
                    )?;
                    self.harness_in_owner_level(lp, |g, lp| -> Result<()> {
                        let id = g
                            .boat_by_uuid(lp, sunrise_sim::lan::playerdata::uuid_ints(uuid))
                            .ok_or("boat click: missing live boat")?;
                        let owner = g
                            .server
                            .serving
                            .as_ref()
                            .ok_or("boat click: no server")?
                            .owner;
                        let conn = g
                            .server
                            .lan
                            .as_ref()
                            .and_then(|h| {
                                h.hub
                                    .guests
                                    .iter()
                                    .find(|p| p.uuid == owner && p.placed)
                                    .map(|p| p.conn)
                            })
                            .ok_or("boat click: owner not connected")?;
                        g.lan_guest_packet(
                            lp,
                            conn,
                            sunrise_protocol::packets::play::Serverbound::Interact(
                                sunrise_protocol::packets::play::Interact {
                                    id: id as i32,
                                    hand: 0,
                                    location: [0.0; 3],
                                    secondary: false,
                                },
                            ),
                        );
                        Ok(())
                    })?;
                }
                "mob_interact" => {
                    // The owner's real Interact packet on a live mob, by UUID.
                    let uuid = u128::from_str_radix(
                        &op["uuid"]
                            .as_str()
                            .ok_or("mob click: missing UUID")?
                            .replace('-', ""),
                        16,
                    )?;
                    self.harness_in_owner_level(lp, |g, lp| -> Result<()> {
                        let id = g
                            .mob_by_uuid(lp, sunrise_sim::lan::playerdata::uuid_ints(uuid))
                            .filter(|&id| {
                                let lv = &lp.common.lv;
                                entity_key_of(&lv.store, id).is_some_and(|key| {
                                    lv.bodies.mobs.contains(key)
                                        && lv.store.base(key).is_some_and(|b| !b.is_removed())
                                })
                            })
                            .ok_or("mob click: missing live mob")?;
                        let owner = g
                            .server
                            .serving
                            .as_ref()
                            .ok_or("mob click: no server")?
                            .owner;
                        let conn = g
                            .server
                            .lan
                            .as_ref()
                            .and_then(|h| {
                                h.hub
                                    .guests
                                    .iter()
                                    .find(|p| p.uuid == owner && p.placed)
                                    .map(|p| p.conn)
                            })
                            .ok_or("mob click: owner not connected")?;
                        g.lan_guest_packet(
                            lp,
                            conn,
                            sunrise_protocol::packets::play::Serverbound::Interact(
                                sunrise_protocol::packets::play::Interact {
                                    id: id as i32,
                                    hand: 0,
                                    location: [0.0; 3],
                                    secondary: false,
                                },
                            ),
                        );
                        Ok(())
                    })?;
                }
                "player_command" => {
                    // The owner's real ServerboundPlayerCommandPacket, through the
                    // server's own handler (START_RIDING_JUMP is action 3).
                    let action = match op["action"].as_str() {
                        Some("start_riding_jump") => 3,
                        Some("stop_riding_jump") => 4,
                        _ => return Err("player command: unknown action".into()),
                    };
                    let data = op["data"].as_i64().ok_or("player command: missing data")? as i32;
                    let owner = self
                        .server
                        .serving
                        .as_ref()
                        .ok_or("command harness: no server")?
                        .owner;
                    self.harness_in_owner_level(lp, |g, lp| -> Result<()> {
                        let (conn, id) = g
                            .server
                            .lan
                            .as_ref()
                            .and_then(|h| {
                                h.hub
                                    .guests
                                    .iter()
                                    .find(|p| p.uuid == owner && p.placed)
                                    .map(|p| (p.conn, p.entity_id))
                            })
                            .ok_or("player command: owner not connected")?;
                        g.server.lan.as_ref().ok_or("player command: no hub")?;
                        g.lan_guest_packet(
                            lp,
                            conn,
                            sunrise_protocol::packets::play::Serverbound::PlayerCommand(
                                sunrise_protocol::packets::play::PlayerCommand { id, action, data },
                            ),
                        );
                        Ok(())
                    })?;
                }
                "use_item" => {
                    let owner = self
                        .server
                        .serving
                        .as_ref()
                        .ok_or("command harness: no server")?
                        .owner;
                    self.harness_in_owner_level(lp, |g, lp| -> Result<()> {
                        let conn = g
                            .server
                            .lan
                            .as_ref()
                            .and_then(|h| {
                                h.hub
                                    .guests
                                    .iter()
                                    .find(|guest| guest.uuid == owner && guest.placed)
                                    .map(|guest| guest.conn)
                            })
                            .ok_or("command harness: owner is not connected")?;
                        g.lan_guest_packet(
                            lp,
                            conn,
                            sunrise_protocol::packets::play::Serverbound::UseItem(
                                sunrise_protocol::packets::play::UseItem {
                                    hand: 0,
                                    sequence: 0,
                                    yaw: 0.0,
                                    pitch: 0.0,
                                },
                            ),
                        );
                        Ok(())
                    })?;
                }
                "frame_map_state" => {
                    // Read saved-map association and live decorations, not network delivery.
                    let uuid = u128::from_str_radix(
                        &op["uuid"]
                            .as_str()
                            .ok_or("frame map: missing UUID")?
                            .replace('-', ""),
                        16,
                    )?;
                    let map_id = op["id"].as_i64().ok_or("frame map: missing map id")? as i32;
                    let state = self.harness_owner(lp, |g, lp| {
                        let Some(super::commands::Target::Frame(id)) = g.target_by_uuid(lp, uuid) else {
                            return Err("frame map: UUID is not a live frame".into());
                        };
                        let actual = entity_uuid_of(&lp.common.lv.store, id).ok_or("frame map: no UUID")?;
                        let frame = body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.item_frames, id)
                            .ok_or("frame map: missing frame")?.clone();
                        if sunrise_sim::lan::playerdata::ints_uuid(actual) != uuid {
                            return Err("frame map: UUID mismatch".into());
                        }
                        let map = g.map(map_id).ok_or("frame map: no backed map")?;
                        let saved = map.to_nbt();
                        let data = saved.get("data").ok_or("frame map: no saved data compound")?;
                        let records = match data.get("frames") {
                            None => &[][..], // the CODEC omits an empty list
                            Some(sunrise_core::nbt::Tag::List(list)) => list.as_slice(),
                            _ => return Err("frame map: frames is not a list".into()),
                        };
                        let record = records.iter().find(|r|
                            sunrise_sim::save::number(r.get("entity_id")) == Some(i64::from(id)));
                        let pos = record.map(|r| match r.get("pos") {
                            Some(sunrise_core::nbt::Tag::IntArray(pos)) => Ok(pos.clone()),
                            _ => Err("frame map: invalid saved position"),
                        }).transpose()?;
                        let rotation = record.map(|r|
                            sunrise_sim::save::number(r.get("rotation"))
                                .ok_or("frame map: missing rotation")).transpose()?;
                        Ok(json!({"id":map_id,"uuid":actual,"kind":frame.kind(),"pos":frame.pos,
                            "center":map.center,"scale":map.scale,"dimension":map.dimension,
                            "saved":record.is_some(),"saved_pos":pos,"saved_rotation":rotation,
                            "decoration":map.decorations.iter().any(|d|d.key==super::maps::Key::Frame(id as i32)),
                            "frame_records":records.len(),
                            "frame_decorations":map.decorations.iter().filter(|d|d.sprite=="map/decorations/frame").count()}))
                    })?;
                    out.push_str(
                        &json!({"cmd":format!("#frame_map {}",op["label"].as_str().unwrap_or("")),
                        "messages":[],"results":[],"state":state})
                        .to_string(),
                    );
                    out.push('\n');
                }
                "map_carried" => {
                    self.harness_owner(lp, |g, lp| {
                        g.tick_maps(lp);
                        Ok(())
                    })?;
                }
                "craft_menu_click" | "craft_menu_state" | "craft_menu_close" => {
                    let owner = self.server.serving.as_ref().ok_or("no server")?.owner;
                    let state = self.harness_in_owner_level(lp, |g, lp| -> Result<Value> {
                        let conn = g.server.lan.as_ref().and_then(|h| h.hub.guests.iter()
                            .find(|p| p.uuid == owner && p.placed).map(|p| p.conn))
                            .ok_or("craft fixture: no connected owner")?;
                        (|| -> Result<Value> {
                            let host = g.server.lan.as_ref().ok_or("no hub")?;
                            let (window, revision, _, _) = g.guest_menus(lp, conn)
                                .and_then(|p| p.crafting.table.as_ref())
                                .ok_or("craft fixture: crafting menu not open")?;
                            let (window, revision) = (*window, *revision);
                            if op["op"] == "craft_menu_click" {
                                // Revision last sent by the real table-content sync, never a fixed 0.
                                eprintln!("craft fixture click: window={window}, revision={revision}");
                                g.lan_guest_packet(lp, conn,
                                    sunrise_protocol::packets::play::Serverbound::ContainerClick(
                                        sunrise_protocol::packets::play::ContainerClick {
                                            container: window, state: revision,
                                            slot: op["slot"].as_i64().ok_or("click slot")? as i16,
                                            button: op["button"].as_i64().unwrap_or(0) as i8,
                                            input: op["input"].as_i64().unwrap_or(0) as i32,
                                            changed: Vec::new(), carried: None,
                                        }));
                                return Ok(Value::Null);
                            }
                            if op["op"] == "craft_menu_close" {
                                g.lan_guest_packet(lp, conn,
                                    sunrise_protocol::packets::play::Serverbound::ContainerClose(
                                        sunrise_protocol::packets::play::ContainerClose { container: window }));
                                return Ok(Value::Null);
                            }
                            let (_, _, menu, _) = g.guest_menus(lp, conn)
                                .and_then(|p| p.crafting.table.as_ref()).unwrap();
                            if menu.kind() != sunrise_sim::menu::Kind::Crafting {
                                return Err("craft fixture: wrong menu kind".into());
                            }
                            let guest = host.hub.guest(conn).ok_or("no guest")?;
                            let players = crate::game::server_side::players::ServerPlayersRef::new(
                                &g.server.players, &lp.common.pl, &lp.pl);
                            let owner_items = sunrise_sim::lan::PlayerRecords::view(&players, guest.player)
                                .expect("a listed guest row has a reachable player record").items;
                            let stack = |s: Option<&sunrise_items::items::ItemStack>| {
                                s.map(|s| json!([&*s.item, s.count,
                                    s.data().and_then(|d| d.map_id),
                                    s.data().and_then(|d| d.map_post_processing)]))
                            };
                            // Table's ten slots plus the owner's live inventory in menu order.
                            let slots: Vec<_> = (0..10).map(|i| stack(menu.slot(i)))
                                .chain((9..36).chain(0..9).map(|i| stack(owner_items.inventory[i].as_ref())))
                                .collect();
                            Ok(json!({"window": window, "kind": "minecraft:crafting",
                                "slots": slots, "carried": stack(owner_items.carried.as_ref()).unwrap_or_else(|| json!([]))}))
                        })()
                    })?;
                    if op["op"] == "craft_menu_state" {
                        let record = json!({"cmd": format!("#craft_menu {}", op["label"].as_str().unwrap_or("")),
                            "state": state, "messages": [], "results": []});
                        out.push_str(&record.to_string());
                        out.push('\n');
                    }
                }
                "map_files" => {
                    let state = self.harness_owner(lp, |g, _lp| {
                        use sunrise_core::nbt::Tag;
                        g.save_maps();
                        let world = g.server.session.root().map_err(|_| "map files: the world is closed")?;
                        let maps: Vec<_> = op["ids"].as_array().ok_or("map IDs")?.iter().map(|id| {
                            let rel = RelPath::new(&format!("data/minecraft/maps/{}.dat", id.as_i64().unwrap())).ok();
                            rel.and_then(|rel| world.read_dat(&rel).ok().flatten()).map(|root| {
                                let data = root.get("data").unwrap_or(&root);
                                let number = |key| match data.get(key) {
                                    Some(Tag::Int(v)) => *v, Some(Tag::Byte(v)) => i32::from(*v), _ => 0,
                                };
                                let colors = match data.get("colors") {
                                    Some(Tag::ByteArray(bytes)) => Some(bytes.len()), _ => None,
                                };
                                json!({"scale": number("scale"), "locked": number("locked") != 0,
                                    "center": [number("xCenter"), number("zCenter")],
                                    "dimension": sunrise_sim::save::text(data.get("dimension")),
                                    "byte_array_length": colors})
                            })
                        }).collect();
                        let last = RelPath::new("data/minecraft/maps/last_id.dat").ok()
                            .and_then(|rel| world.read_dat(&rel).ok().flatten())
                            .and_then(|tag| match tag.get("data").and_then(|d| d.get("map")) {
                                Some(Tag::Int(v)) => Some(*v), _ => None,
                            });
                        Ok(json!({"maps": maps, "last_id": last}))
                    })?;
                    out.push_str(
                        &json!({"cmd": "#map_files", "state": state,
                        "messages": [], "results": []})
                        .to_string(),
                    );
                    out.push('\n');
                }
                "map_state" => {
                    let id = op["id"].as_i64().ok_or("command harness: map id")? as i32;
                    let value = self.harness_owner(lp, |g, _lp| {
                        Ok(match g.map(id) {
                            Some(m) => {
                                let mut value = format!(
                                    "scale={},locked={},center={},{}",
                                    m.scale, m.locked, m.center[0], m.center[1]
                                );
                                if op["red_x"].as_bool().unwrap_or(false) {
                                    let count = m
                                        .decorations
                                        .iter()
                                        .filter(|d| d.sprite == "map/decorations/red_x")
                                        .count();
                                    value.push_str(&format!(",red_x={count}"));
                                }
                                value
                            }
                            None => "missing".to_owned(),
                        })
                    })?;
                    let record = json!({"cmd": format!("#map_state {id}"),
                        "messages": [spans(&Text::literal(value))], "results": []});
                    out.push_str(&record.to_string());
                    out.push('\n');
                }
                "light" => {
                    let pos = std::array::from_fn::<_, 3, _>(|i| {
                        op["pos"][i].as_i64().unwrap_or(0) as i32
                    });
                    let levels = self.harness_owner(lp, |g, lp| {
                        use sunrise_sim::mobs::spawn_rules::SpawnLevel;
                        let view = crate::game::server_side::ServerAtRef { g: &*g, lp: &*lp };
                        view.with_natural_level(|level| {
                            Ok([
                                level.block_light(pos[0], pos[1], pos[2]),
                                level.sky_light(pos[0], pos[1], pos[2]),
                            ])
                        })
                    })?;
                    let record = json!({"cmd": format!("#light {}", op["pos"]),
                        "messages": [], "results": levels.map(|v| (true, v))});
                    out.push_str(&record.to_string());
                    out.push('\n');
                }
                "merchant_saved_stats" => {
                    let (state, raw) = self.harness_owner(lp, |g, lp| {
                        g.load_stats(lp);
                        if !lp.common.pl.stats.loaded { return Err("merchant stats not loaded".into()); }
                        g.save_stats(lp);
                        let uuid = g.level.player_uuid.ok_or("merchant stats UUID")?;
                        let rel = RelPath::new(&format!("players/stats/{}.json", sunrise_sim::save::uuid_text(uuid)))?;
                        let world = g.server.session.root().map_err(|_| "merchant stats: the world is closed")?;
                        let bytes = world.read_bytes(&rel)?.ok_or("merchant stats file")?;
                        let raw = String::from_utf8(bytes)?;
                        let saved: Value = serde_json::from_str(&raw)?;
                        let value = |ty: &str, key: &str| saved["stats"][ty][key].as_i64().unwrap_or(0);
                        Ok((json!({"uuid":uuid,"books":value("minecraft:crafted","minecraft:bookshelf"),
                            "glass":value("minecraft:crafted","minecraft:glass"),
                            "trades":value("minecraft:custom","minecraft:traded_with_villager")}), raw))
                    })?;
                    let label = op["label"].as_str().unwrap_or("");
                    std::fs::write(
                        output.with_file_name(format!("native-merchant-stats-{label}.json")),
                        raw,
                    )?;
                    out.push_str(
                        &json!({"cmd":format!("#merchant_saved_stats {label}"),
                        "messages":[],"results":[],"state":state})
                        .to_string(),
                    );
                    out.push('\n');
                }
                "merchant_action" | "merchant_state" => {
                    let observe = op["op"] == "merchant_state";
                    let state = self.harness_in_owner_level(lp, |g, lp| -> Result<Value> {
                        let host = g.server.lan.as_ref().ok_or("merchant oracle: no hub")?;
                        let owner = g
                            .server.serving
                            .as_ref()
                            .ok_or("merchant oracle: no server")?
                            .owner;
                        let conn = host
                            .hub
                            .guests
                            .iter()
                            .find(|p| p.uuid == owner && p.placed)
                            .ok_or("merchant oracle: owner not connected")?
                            .conn;
                        if observe {
                            return Ok(g
                                .harness_merchant(lp, host, conn)
                                .ok_or("merchant oracle: no live menu")?
                                .2);
                        }
                        use sunrise_protocol::packets::play::{self, Serverbound as S};
                        let packet = match op["action"].as_str().unwrap_or("") {
                            "open" => {
                                let uuid = u128::from_str_radix(
                                    op["uuid"]
                                        .as_str()
                                        .ok_or("merchant oracle: UUID")?
                                        .replace('-', "")
                                        .as_str(),
                                    16,
                                )?;
                                let Some(super::commands::Target::Mob(id)) =
                                    g.target_by_uuid(lp, uuid)
                                else {
                                    return Err("merchant oracle: missing live mob".into());
                                };
                                S::Interact(play::Interact {
                                    id: id as i32,
                                    hand: 0,
                                    location: [0.0; 3],
                                    secondary: false,
                                })
                            }
                            "select" => S::SelectTrade(play::SelectTrade {
                                item: op["index"].as_i64().unwrap_or(0) as i32,
                            }),
                            "click" => {
                                let (container, state, _) = g
                                    .harness_merchant(lp, host, conn)
                                    .ok_or("merchant oracle: no menu")?;
                                S::ContainerClick(play::ContainerClick {
                                    container,
                                    state,
                                    slot: op["slot"].as_i64().ok_or("merchant oracle: slot")?
                                        as i16,
                                    button: op["button"].as_i64().unwrap_or(0) as i8,
                                    input: op["input"].as_i64().unwrap_or(0) as i32,
                                    changed: Vec::new(),
                                    carried: None,
                                })
                            }
                            "close" => S::ContainerClose(play::ContainerClose {
                                container: g
                                    .harness_merchant(lp, host, conn)
                                    .ok_or("merchant oracle: no menu")?
                                    .0,
                            }),
                            _ => return Err("merchant oracle: unknown action".into()),
                        };
                        eprintln!("merchant action receipt: action={} owner={owner:032x} conn={conn} menu={:?} clock={}",
                            op["action"], g.harness_merchant(lp, host, conn).map(|(w, r, _)| (w, r)), g.level_data.game_time);
                        g.lan_guest_packet(lp, conn, packet);
                        Ok(Value::Null)
                    })?;
                    if observe {
                        let mut state = state;
                        if !op["offer_packets"].as_bool().unwrap_or(false) {
                            state.as_object_mut().unwrap().remove("sent_offers");
                            for offer in state["offers"].as_array_mut().unwrap() {
                                offer.as_object_mut().unwrap().remove("demand");
                            }
                        }
                        out.push_str(&json!({"cmd":format!("#merchant_state {}",op["label"].as_str().unwrap_or("")),
                            "messages":[],"results":[],"state":state}).to_string());
                        out.push('\n');
                    }
                }
                "menu_state" => {
                    let (_, own_slots, _) = self.harness_owner_menu(lp)?;
                    let record = json!({"cmd": format!("#menu_state {}", op["label"].as_str().unwrap_or("")),
                        "messages": [], "results": [], "state": {"own_slots": own_slots}});
                    out.push_str(&record.to_string());
                    out.push('\n');
                }
                "close_menu" => {
                    let (conn, _, window) = self.harness_owner_menu(lp)?;
                    self.harness_in_owner_level(lp, |g, lp| -> Result<()> {
                        g.lan_guest_packet(
                            lp,
                            conn,
                            sunrise_protocol::packets::play::Serverbound::ContainerClose(
                                sunrise_protocol::packets::play::ContainerClose {
                                    container: window,
                                },
                            ),
                        );
                        Ok(())
                    })?;
                }
                "use_block" => {
                    // Exercise the connected owner's normal server packet route.
                    let pos = std::array::from_fn(|i| op["pos"][i].as_i64().unwrap_or(0) as i32);
                    let sequence = op["sequence"].as_i64().unwrap_or(0) as i32;
                    let face = op["face"].as_i64().unwrap_or(1) as i32;
                    let owner = self
                        .server
                        .serving
                        .as_ref()
                        .ok_or("command harness: no server")?
                        .owner;
                    self.harness_in_owner_level(lp, |g, lp| -> Result<()> {
                        let conn = g
                            .server
                            .lan
                            .as_ref()
                            .and_then(|h| {
                                h.hub
                                    .guests
                                    .iter()
                                    .find(|guest| guest.uuid == owner && guest.placed)
                                    .map(|guest| guest.conn)
                            })
                            .ok_or("command harness: owner is not connected")?;
                        g.lan_guest_packet(
                            lp,
                            conn,
                            sunrise_protocol::packets::play::Serverbound::UseItemOn(
                                sunrise_protocol::packets::play::UseItemOn {
                                    hand: 0,
                                    pos,
                                    face,
                                    cursor: [0.5, 1.0, 0.5],
                                    inside: false,
                                    world_border: false,
                                    sequence,
                                },
                            ),
                        );
                        if !g
                            .server
                            .lan
                            .as_ref()
                            .and_then(|h| h.hub.guest(conn))
                            .is_some_and(|p| p.ack_up_to.get() >= sequence)
                        {
                            return Err("use block: owner packet was not acknowledged".into());
                        }
                        Ok(())
                    })?;
                }
                "random_tick" => {
                    // A sampled single-position tickChunk kernel: no scheduling, selection or precipitation.
                    let [x, y, z] = op_pos(&op)?;
                    let at = sunrise_core::position::BlockPos::new(x, y, z);
                    let n = op_repeat(&op)?;
                    let record = op_flag(&op, "record", false)?;
                    self.harness_owner(lp, |g, lp| {
                        g.with_level_access(lp, false, |_, level, _| {
                            tick_target(
                                [x, y, z],
                                level.min_y(),
                                level.max_y(),
                                level.is_loaded(at),
                            )
                        })?;
                        for _ in 0..n {
                            g.with_level_access(lp, false, |b, level, ticks| -> Result<()> {
                                b.random_tick(level, ticks, at);
                                Ok(())
                            })?;
                            // Drain per level: the tick queued its effects on the owner's level, not the restored one.
                            g.server_process_level_events(lp)?;
                        }
                        Ok(())
                    })?;
                    if record {
                        let record = json!({
                            "cmd": format!("#random_tick {x} {y} {z} {n}"),
                            "messages": [],
                            "results": [],
                        });
                        out.push_str(&record.to_string());
                        out.push('\n');
                    }
                }
                "crafter_tick" => {
                    let [x, y, z] =
                        std::array::from_fn(|i| op["pos"][i].as_i64().unwrap_or(0) as i32);
                    self.harness_owner(lp, |g, lp| {
                        let state = lp.common.lv.world.block(x, y, z);
                        let name = &*g.res.facts().get(state).name;
                        if name != "minecraft:crafter" && name != "minecraft:dispenser" {
                            return Err(
                                "command harness: crafter tick without a crafter or dispenser"
                                    .into(),
                            );
                        }
                        g.dispense_from(lp, sunrise_core::position::BlockPos::new(x, y, z), state)
                    })?;
                }
                "sync_randoms" => {
                    // docs/parity-workflow.md "Randoms that repeat": this thread's uniquifier, then the owner level's `level_seed` (not the world's).
                    let field = |key: &str| {
                        json_i64(&op[key]).ok_or_else(|| format!("sync_randoms: no {key}"))
                    };
                    let (uniquifier, entity_id, level_seed) = (
                        field("uniquifier")?,
                        field("entity_id")?,
                        field("level_seed")?,
                    );
                    #[cfg(feature = "state-digest")]
                    let rand_value = match op.get("rand_value") {
                        None => None,
                        Some(v) => {
                            let n = json_i64(v)
                                .ok_or("sync_randoms: `rand_value` must be an integer")?;
                            Some(
                                i32::try_from(n)
                                    .map_err(|_| "sync_randoms: `rand_value` out of i32 range")?,
                            )
                        }
                    };
                    #[cfg(feature = "state-digest")]
                    let player_seed = match op.get("player_seed") {
                        None => None,
                        Some(v) => Some(
                            json_i64(v).ok_or("sync_randoms: `player_seed` must be an integer")?,
                        ),
                    };
                    sunrise_level::random_source::set_thread_uniquifier(uniquifier)?;
                    self.harness_owner(lp, |g, lp| {
                        #[cfg(feature = "state-digest")]
                        if player_seed.is_some() && lp.common.pl.player.is_none() {
                            return Err("sync_randoms: player_seed requested with no player".into());
                        }
                        g.server.next_entity = u32::try_from(entity_id)?;
                        sunrise_core::random::RandomSource::set_seed(
                            lp.common.lv.world.random.get_mut(),
                            level_seed,
                        );
                        #[cfg(feature = "state-digest")]
                        if let Some(rv) = rand_value {
                            lp.common.lv.block_ticks.random_tick_value = rv;
                        }
                        #[cfg(feature = "state-digest")]
                        if let Some(ps) = player_seed
                            && let Some(player) = lp.common.pl.player.as_mut()
                        {
                            sunrise_core::random::RandomSource::set_seed(&mut player.random, ps);
                        }
                        Ok(())
                    })?;
                    #[cfg(feature = "state-digest")]
                    if let Some(writer) = transcript.as_mut() {
                        writer.record_point(lp, self, script_line, false)?;
                    }
                }
                "break" => {
                    let pos = std::array::from_fn(|i| op["pos"][i].as_i64().unwrap_or(0) as i32);
                    self.harness_owner(lp, |g, lp| g.break_block(lp, pos))?;
                }
                "portal" => self.harness_portal(lp)?,
                "destroy_progress" => {
                    let pos = std::array::from_fn(|i| op["pos"][i].as_i64().unwrap_or(0) as i32);
                    let bits = self.harness_owner(lp, |g, lp| {
                        if let Some(player) = lp.common.pl.player.as_mut() {
                            player.ground.on_ground = true;
                        }
                        Ok(g.destroy_progress(lp, pos).to_bits())
                    })?;
                    let record = json!({
                        "cmd": "#destroy_progress",
                        "messages": [],
                        "results": [[true, bits]],
                    });
                    out.push_str(&record.to_string());
                    out.push('\n');
                }
                "falling" => {
                    // Physical falling blocks are not command-selector targets
                    // yet. Inspect the actual level rather than that unrelated gap.
                    let dimension = op["dimension"].as_str().unwrap_or("minecraft:overworld");
                    let block = op["block"].as_str().unwrap_or("minecraft:sand");
                    let no_gravity = op["no_gravity"].as_bool().unwrap_or(false);
                    let arg = DimArg::harness(HarnessText::new(dimension))
                        .ok_or_else(|| format!("command harness: unknown dimension {dimension}"))?;
                    let level = self
                        .admit_level(lp, LevelChoice::argument(arg, ArgumentUse::Harness))
                        .map_err(|e| {
                            format!("command harness: could not enter {dimension}: {e}")
                        })?;
                    let discard = op["discard"].as_bool() == Some(true);
                    let count = self
                        .run_in_level(lp, level, |g, lp| {
                            let facts = g.common.res.facts();
                            let found: Vec<_> = lp
                                .common
                                .lv
                                .bodies
                                .falling
                                .iter()
                                .filter(|(_, f)| {
                                    &*facts.get(f.state).name == block && f.no_gravity == no_gravity
                                })
                                .map(|(key, _)| key)
                                .collect();
                            if discard {
                                let mut edit = g.edit_server(lp);
                                for &key in &found {
                                    edit.remove(
                                        key,
                                        sunrise_sim::store::base::RemovalReason::Discarded,
                                    );
                                }
                            }
                            found.len()
                        })
                        .map_err(|e| format!("command harness: the level is not open: {e}"))?;
                    let record = json!({
                        "cmd": format!("#falling {dimension} {block} {no_gravity}"),
                        "messages": [],
                        "results": [[true, count]],
                    });
                    out.push_str(&record.to_string());
                    out.push('\n');
                }
                other => return Err(format!("command harness: unknown op {other}").into()),
            }
        }
        #[cfg(feature = "state-digest")]
        if let Some(mut writer) = transcript {
            writer.complete()?;
        }
        std::fs::write(output, out)?;
        Ok(())
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;
use sunrise_gameplay_common::game::creatures::CreaturesControlGameExt1 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;
use sunrise_gameplay_common::game::commands_common::{body_by_id, entity_key_of, entity_uuid_of};

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

#[cfg(test)]
mod tests {
    use super::{json_i64, op_flag, op_pos, op_repeat, tick_target};
    use serde_json::{Value, json};

    fn raw(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn positions_are_validated_not_defaulted() {
        assert_eq!(
            op_pos(&json!({"pos": [1, -2032, -30_000_000]})).unwrap(),
            [1, -2032, -30_000_000]
        );
        assert_eq!(op_pos(&raw(r#"{"pos": [-0, 1, -0]}"#)).unwrap(), [0, 1, 0]);
        for bad in [
            json!({}),
            json!({"pos": [1, 2]}),
            json!({"pos": [1, 2, 3, 4]}),
            json!({"pos": [1.5, 2, 3]}),
            json!({"pos": ["1", 2, 3]}),
            json!({"pos": [1, 2, null]}),
            json!({"pos": [30_000_000, 0, 0]}),
            json!({"pos": [0, 0, 30_000_000]}),
            json!({"pos": [30_000_001, 0, 0]}),
        ] {
            assert!(op_pos(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn unloaded_and_out_of_height_targets_are_rejected() {
        // The runner fails here instead of ticking a chunk vanilla would load and generate.
        assert!(tick_target([0, 0, 0], -64, 320, true).is_ok());
        assert!(tick_target([0, -64, 0], -64, 320, true).is_ok());
        assert!(tick_target([0, 319, 0], -64, 320, true).is_ok());
        for (at, min_y, max_y, loaded) in [
            ([0, 320, 0], -64, 320, true),
            ([0, -65, 0], -64, 320, true),
            ([0, -2032, 0], 0, 256, true),
            ([0, 209, 0], 0, 256, false),
        ] {
            let error = tick_target(at, min_y, max_y, loaded)
                .unwrap_err()
                .to_string();
            assert!(error.starts_with("op: `pos`"), "{error}");
        }
    }

    #[test]
    fn negative_zero_reads_as_an_integer() {
        assert_eq!(json_i64(&raw("-0")), Some(0));
        assert_eq!(json_i64(&json!(0)), Some(0));
        assert_eq!(json_i64(&json!(-1)), Some(-1));
        assert_eq!(json_i64(&raw("0.0")), None);
        assert_eq!(json_i64(&json!(1.5)), None);
        assert_eq!(op_repeat(&raw(r#"{"n": -0}"#)).unwrap(), 0);
    }

    #[test]
    fn flags_must_be_json_booleans() {
        assert!(!op_flag(&json!({}), "record", false).unwrap());
        assert!(op_flag(&json!({"record": true}), "record", false).unwrap());
        assert!(!op_flag(&json!({"record": false}), "record", true).unwrap());
        for bad in [
            json!({"record": "true"}),
            json!({"record": 1}),
            json!({"record": null}),
        ] {
            assert!(op_flag(&bad, "record", false).is_err(), "{bad}");
        }
    }

    #[test]
    fn repeat_counts_are_bounded() {
        assert_eq!(op_repeat(&json!({})).unwrap(), 1);
        assert_eq!(op_repeat(&json!({"n": 0})).unwrap(), 0);
        assert_eq!(op_repeat(&json!({"n": 4096})).unwrap(), 4096);
        for bad in [
            json!({"n": -1}),
            json!({"n": 4097}),
            json!({"n": 1.5}),
            json!({"n": "4"}),
        ] {
            assert!(op_repeat(&bad).is_err(), "{bad}");
        }
    }
}
