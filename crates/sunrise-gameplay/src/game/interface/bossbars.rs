//! `/bossbar` (BossBarCommands) and drawing the custom boss bars.
use super::{
    Dim,
    commands_common::{R, Target, err},
};
use indexmap::IndexMap;
use sunrise_command::{Arg, Context};
use sunrise_core::{
    fast_hash::FxHashSet, identifier::Identifier, java_hash_map::JavaHashMap, nbt::Tag,
};
use sunrise_game_data::{
    bossbar::{self, BossBars},
    scoreboard::{self as sb, Comp, canonical_component, json_to_tag},
    text::Text,
};
use sunrise_protocol::packets::play::{self, BossAction, Clientbound as C};
use sunrise_sim::{mobs::Species, scoreboard_cmd::format_list};

#[derive(Default)]
pub struct BossState {
    pub bars: BossBars,
    /// CustomBossEvents' default HashMap order, used only by the list reply.
    pub(in crate::game) listing: JavaHashMap<Identifier, usize>, // ORDER: CustomBossEvents.events
    pub(in crate::game) loaded: bool,
    /// What each viewer was last sent, so a change becomes one packet.
    pub(in crate::game) sent: IndexMap<u128, IndexMap<u128, Offer>>, // ORDER: ServerBossEvent.addPlayer, a viewer's bars in the order they were added
    /// The last custom name of the fight dragon.
    pub(in crate::game) dragon_name: Option<Tag>,
}

impl BossState {
    /// What a viewer was last sent for a bar: progress, color, overlay and
    /// the darken, music and fog flags.
    #[cfg(any(test, feature = "test-support"))]
    pub fn sent_state(&self, viewer: u128, bar: u128) -> Option<(f32, i32, i32, bool, bool, bool)> {
        let o = self.sent.get(&viewer)?.get(&bar)?;
        Some((o.progress, o.color, o.overlay, o.darken, o.music, o.fog))
    }

    pub(in crate::game::server_side) fn add_bar(&mut self, id: &str, name: Comp) -> bool {
        if !self.bars.add(id, name) {
            return false;
        }
        if let Ok(key) = Identifier::parse(id) {
            self.listing.put(key, self.bars.bars.len() - 1);
        }
        true
    }

    pub(in crate::game::server_side) fn remove_bar(&mut self, id: &str) {
        self.bars.remove(id);
        if let Ok(key) = Identifier::parse(id) {
            self.listing.remove(&key);
        }
        // Vec removal shifts indices. Replacing existing map values keeps
        // its table and bucket chains intact, unlike reconstructing the map.
        for (index, bar) in self.bars.bars.iter().enumerate() {
            if let Ok(key) = Identifier::parse(&bar.id) {
                self.listing.put(key, index);
            }
        }
    }

    pub(in crate::game::server_side) fn rebuild_listing(&mut self) {
        self.listing = JavaHashMap::default();
        for (index, bar) in self.bars.bars.iter().enumerate() {
            if let Ok(key) = Identifier::parse(&bar.id) {
                self.listing.put(key, index);
            }
        }
    }

    pub(in crate::game::server_side) fn listed_bars(&self) -> Vec<&bossbar::BossBar> {
        let mut bars: Vec<_> = self
            .listing
            .entries()
            .filter_map(|(_, index)| self.bars.bars.get(*index))
            .collect();
        // The existing permissive loader can retain invalid legacy IDs.
        // Preserve those entries rather than dropping them from the reply.
        if bars.len() != self.bars.bars.len() {
            for bar in &self.bars.bars {
                if !bars.iter().any(|listed| listed.id == bar.id) {
                    bars.push(bar);
                }
            }
        }
        bars
    }
}

pub(in crate::game::server_side) fn num(n: impl std::fmt::Display) -> Text {
    Text::literal(n.to_string())
}

impl crate::game::ServerGame<'_> {
    /// `data/minecraft/custom_boss_events.dat` of the world.
    fn bossbar_rel() -> sunrise_sim::save::root::RelPath {
        crate::game::server_side::world_session::rel("data/minecraft/custom_boss_events.dat")
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn bossbar_path(&self) -> std::path::PathBuf {
        self.with_world_dir(|world| world.join(Self::bossbar_rel().as_str()))
            .expect("a world is open")
    }
    pub fn load_bossbars(&mut self) {
        if self.server.bosses.loaded || !self.common.is_logical_server() {
            return;
        }
        self.server.bosses.loaded = true;
        if let Some(root) = self.read_world_dat(&Self::bossbar_rel())
            && let Some(data) = root.get("data")
        {
            self.server.bosses.bars = BossBars::unpack(data);
        }
        self.server.bosses.rebuild_listing();
        self.common.ui.registries.bossbars = self.server.bosses.bars.ids();
    }
    pub fn save_bossbars(&self) {
        if !self.server.bosses.loaded || !self.common.is_logical_server() {
            return;
        }
        let rel = Self::bossbar_rel();
        if self.server.bosses.bars.bars.is_empty() && !self.world_file_exists(&rel) {
            return;
        }
        if let Err(e) = self.write_world_dat(
            &rel,
            Tag::compound([
                ("data", self.server.bosses.bars.pack()),
                ("DataVersion", Tag::Int(sunrise_world::DATA_VERSION)),
            ]),
        ) {
            log::warn!("boss bars were not written: {e}");
        }
    }
    pub(in crate::game::server_side) fn bossbar_exists(&self, id: &str) -> bool {
        self.server.bosses.bars.get(id).is_some()
    }
    /// `CustomBossEvent.setValue` / `setMax`, as `execute store ... bossbar
    /// <id> value|max` calls them: the integer is stored as given and only
    /// the progress is clamped.
    pub(in crate::game::server_side) fn set_bossbar_value(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: &str,
        value: bool,
        v: i32,
    ) {
        if let Some(b) = self.server.bosses.bars.get_mut(id) {
            // CustomBossEvent.setValue/setMax store the number verbatim and
            // clamp only the progress derived from it.
            if value {
                b.value = v;
            } else {
                b.max = v;
            }
        }
        self.publish_boss_bars(lp);
    }
    pub(in crate::game::server_side) fn bar_id(ctx: &Context) -> String {
        match ctx.get("id") {
            Some(Arg::Resource(id)) => id.clone(),
            _ => String::new(),
        }
    }
    pub(in crate::game::server_side) fn bar_checked(&self, ctx: &Context) -> R<String> {
        let id = Self::bar_id(ctx);
        if self.server.bosses.bars.get(&id).is_none() {
            return Err(err("commands.bossbar.unknown", &[&id]));
        }
        Ok(id)
    }
    pub(in crate::game::server_side) fn cmd_bossbar(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: &str,
        ctx: &Context,
    ) -> R<i32> {
        self.load_bossbars();
        let result = self.bossbar_command(lp, id, ctx);
        self.bossbars_changed(lp);
        result
    }
    /// The bars changed: refresh the command suggestions and tell the viewers.
    pub(in crate::game::server_side) fn bossbars_changed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        self.common.ui.registries.bossbars = self.server.bosses.bars.ids();
        self.publish_boss_bars(lp);
    }
    /// `CustomBossEvents.create`: a new bar with a UUID drawn from the level's
    /// random. None if the id is taken.
    pub(in crate::game::server_side) fn add_custom_bossbar(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: &str,
        name: Comp,
    ) -> Option<u128> {
        if !self.server.bosses.add_bar(id, name) {
            return None;
        }
        let uuid = sunrise_sim::lan::playerdata::ints_uuid(sunrise_sim::save::insecure_uuid(
            lp.common.lv.world.random.get_mut(),
        ));
        self.server.bosses.bars.get_mut(id)?.uuid = uuid;
        Some(uuid)
    }
    pub(in crate::game::server_side) fn bossbar_command(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: &str,
        ctx: &Context,
    ) -> R<i32> {
        match id {
            "bossbar.add" => {
                let bar = Self::bar_id(ctx);
                if self.server.bosses.bars.get(&bar).is_some() {
                    return Err(err("commands.bossbar.create.failed", &[&bar]));
                }
                let name = self.component_json(lp, ctx, "name")?;
                self.add_custom_bossbar(lp, &bar, name);
                let shown = self
                    .server
                    .bosses
                    .bars
                    .get(&bar)
                    .map(|b| b.display_name())
                    .unwrap_or_default();
                self.feedback(
                    lp,
                    Text::translate("commands.bossbar.create.success", &[shown]),
                );
                return Ok(self.server.bosses.bars.bars.len() as i32);
            }
            "bossbar.list" => {
                let names: Vec<Text> = self
                    .server
                    .bosses
                    .listed_bars()
                    .into_iter()
                    .map(sunrise_game_data::bossbar::BossBar::display_name)
                    .collect();
                let n = names.len();
                if n == 0 {
                    self.feedback(lp, Text::translate("commands.bossbar.list.bars.none", &[]));
                } else {
                    self.feedback(
                        lp,
                        Text::translate(
                            "commands.bossbar.list.bars.some",
                            &[num(n), format_list(names)],
                        ),
                    );
                }
                return Ok(n as i32);
            }
            _ => {}
        }
        let bar = self.bar_checked(ctx)?;
        let shown = |g: &Self| {
            g.server
                .bosses
                .bars
                .get(&bar)
                .map(|b| b.display_name())
                .unwrap_or_default()
        };
        let last = ctx.literals.last().cloned().unwrap_or_default();
        match id {
            "bossbar.remove" => {
                let s = shown(self);
                self.server.bosses.remove_bar(&bar);
                self.feedback(lp, Text::translate("commands.bossbar.remove.success", &[s]));
                Ok(self.server.bosses.bars.bars.len() as i32)
            }
            "bossbar.get" => {
                let b = self
                    .server
                    .bosses
                    .bars
                    .get(&bar)
                    .cloned()
                    .unwrap_or_else(|| {
                        sunrise_game_data::bossbar::BossBar::new(&bar, sb::literal(&bar))
                    });
                let s = b.display_name();
                Ok(match last.as_str() {
                    "value" => {
                        self.feedback(
                            lp,
                            Text::translate("commands.bossbar.get.value", &[s, num(b.value)]),
                        );
                        b.value
                    }
                    "max" => {
                        self.feedback(
                            lp,
                            Text::translate("commands.bossbar.get.max", &[s, num(b.max)]),
                        );
                        b.max
                    }
                    "visible" => {
                        let key = if b.visible {
                            "commands.bossbar.get.visible.visible"
                        } else {
                            "commands.bossbar.get.visible.hidden"
                        };
                        self.feedback(lp, Text::translate(key, &[s]));
                        i32::from(b.visible)
                    }
                    _ => {
                        let names = self.bossbar_player_names(lp, &b.players);
                        let n = names.len();
                        if n == 0 {
                            self.feedback(
                                lp,
                                Text::translate("commands.bossbar.get.players.none", &[s]),
                            );
                        } else {
                            self.feedback(
                                lp,
                                Text::translate(
                                    "commands.bossbar.get.players.some",
                                    &[s, num(n), format_list(names)],
                                ),
                            );
                        }
                        n as i32
                    }
                })
            }
            _ => self.bossbar_set(lp, id, ctx, &bar, &last),
        }
    }
    pub(in crate::game::server_side) fn bossbar_set(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: &str,
        ctx: &Context,
        bar: &str,
        last: &str,
    ) -> R<i32> {
        let shown = |g: &Self| {
            g.server
                .bosses
                .bars
                .get(bar)
                .map(|b| b.display_name())
                .unwrap_or_default()
        };
        let int = |name: &str| match ctx.get(name) {
            Some(Arg::Int(v)) => *v,
            _ => 0,
        };
        match id {
            "bossbar.set.name" => {
                let name = self.component_json(lp, ctx, "name")?;
                let b = self.server.bosses.bars.get_mut(bar).expect("checked");
                // BossBarCommands.setName: Component.equals, not its JSON spelling.
                if canonical_component(&b.name) == canonical_component(&name) {
                    return Err(err("commands.bossbar.set.name.unchanged", &[]));
                }
                b.name = name;
                let s = shown(self);
                self.feedback(
                    lp,
                    Text::translate("commands.bossbar.set.name.success", &[s]),
                );
                Ok(0)
            }
            "bossbar.set.color" | "bossbar.set.style" => {
                let color = id.ends_with("color");
                let b = self.server.bosses.bars.get_mut(bar).expect("checked");
                let slot = if color { &mut b.color } else { &mut b.style };
                if slot == last {
                    return Err(err(
                        if color {
                            "commands.bossbar.set.color.unchanged"
                        } else {
                            "commands.bossbar.set.style.unchanged"
                        },
                        &[],
                    ));
                }
                *slot = last.to_owned();
                let s = shown(self);
                self.feedback(
                    lp,
                    Text::translate(
                        if color {
                            "commands.bossbar.set.color.success"
                        } else {
                            "commands.bossbar.set.style.success"
                        },
                        &[s],
                    ),
                );
                Ok(0)
            }
            "bossbar.set.value" | "bossbar.set.max" => {
                let is_value = id.ends_with("value");
                let v = int(if is_value { "value" } else { "max" });
                let b = self.server.bosses.bars.get_mut(bar).expect("checked");
                let slot = if is_value { &mut b.value } else { &mut b.max };
                if *slot == v {
                    return Err(err(
                        if is_value {
                            "commands.bossbar.set.value.unchanged"
                        } else {
                            "commands.bossbar.set.max.unchanged"
                        },
                        &[],
                    ));
                }
                *slot = v;
                let s = shown(self);
                self.feedback(
                    lp,
                    Text::translate(
                        if is_value {
                            "commands.bossbar.set.value.success"
                        } else {
                            "commands.bossbar.set.max.success"
                        },
                        &[s, num(v)],
                    ),
                );
                Ok(v)
            }
            "bossbar.set.visible" => {
                let visible = matches!(ctx.get("visible"), Some(Arg::Bool(true)));
                let b = self.server.bosses.bars.get_mut(bar).expect("checked");
                if b.visible == visible {
                    return Err(err(
                        if visible {
                            "commands.bossbar.set.visibility.unchanged.visible"
                        } else {
                            "commands.bossbar.set.visibility.unchanged.hidden"
                        },
                        &[],
                    ));
                }
                b.visible = visible;
                let s = shown(self);
                self.feedback(
                    lp,
                    Text::translate(
                        if visible {
                            "commands.bossbar.set.visible.success.visible"
                        } else {
                            "commands.bossbar.set.visible.success.hidden"
                        },
                        &[s],
                    ),
                );
                Ok(0)
            }
            _ => {
                // players [<targets>]: replace the set. No argument clears it.
                let targets = if ctx.get("targets").is_some() {
                    self.entities(lp, ctx, "targets", true)?
                } else {
                    Vec::new()
                };
                let mut uuids = Vec::new();
                let mut names = Vec::new();
                for t in &targets {
                    let Some(uuid) = self.player_target_uuid(lp, *t) else {
                        continue;
                    };
                    if !uuids.contains(&uuid) {
                        uuids.push(uuid);
                        names.push(self.target_name(lp, *t));
                    }
                }
                let b = self.server.bosses.bars.get_mut(bar).expect("checked");
                let mut had = b.players.clone();
                had.sort();
                let mut next = uuids.clone();
                next.sort();
                if had == next {
                    return Err(err("commands.bossbar.set.players.unchanged", &[]));
                }
                b.players = uuids;
                let n = b.players.len();
                let s = shown(self);
                if n == 0 {
                    self.feedback(
                        lp,
                        Text::translate("commands.bossbar.set.players.success.none", &[s]),
                    );
                } else {
                    self.feedback(
                        lp,
                        Text::translate(
                            "commands.bossbar.set.players.success.some",
                            &[s, num(targets.len()), format_list(names)],
                        ),
                    );
                }
                Ok(n as i32)
            }
        }
    }
    /// A component argument as JSON with its selectors resolved.
    pub(in crate::game::server_side) fn component_json(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
        name: &str,
    ) -> R<Comp> {
        let Some(Arg::Str(json)) = ctx.get(name) else {
            return Ok(sb::literal(""));
        };
        let value: Comp =
            serde_json::from_str(json).map_err(|e| err("argument.component.invalid", &[&e]))?;
        Ok(self.resolve_component(lp, value))
    }

    /// Names of the online players in a boss bar's set, in join order.
    pub(in crate::game::server_side) fn bossbar_player_names(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        players: &[[i32; 4]],
    ) -> Vec<Text> {
        self.known_boss_players(lp)
            .into_iter()
            .filter(|(uuid, _)| players.contains(uuid))
            .map(|(_, name)| name)
            .collect()
    }
    /// The players who can be told about a bar: the one in place, then guests.
    pub(in crate::game::server_side) fn known_boss_players(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Vec<([i32; 4], Text)> {
        let mut out = Vec::new();
        if lp.common.pl.player.is_some() && !self.server.players.actor_fake() {
            out.push((self.acting_uuid(lp), self.target_name(lp, Target::Player)));
        }
        if let Some(host) = &self.server.lan {
            for g in host
                .hub
                .guests
                .iter()
                .filter(|g| g.placed && g.participates_online())
            {
                let ints = sunrise_sim::lan::playerdata::uuid_ints(g.uuid);
                if out.iter().any(|(uuid, _)| *uuid == ints) {
                    continue;
                }
                // `Player::getDisplayName`: the team's formatting, the
                // `/tell` click, the entity hover and the name for shift-click.
                out.push((ints, self.common.player_text(&g.name, g.uuid)));
            }
        }
        out
    }
    pub(in crate::game::server_side) fn player_target_uuid(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        target: Target,
    ) -> Option<[i32; 4]> {
        match target {
            Target::Player => Some(self.acting_uuid(lp)),
            Target::Guest(conn) => self.server.lan.as_ref().and_then(|h| {
                h.hub
                    .guests
                    .iter()
                    .find(|g| g.conn == conn)
                    .map(|g| sunrise_sim::lan::playerdata::uuid_ints(g.uuid))
            }),
            _ => None,
        }
    }

    // ---- ServerBossEvent delivery ------------------------------------------------

    /// Tell every connected viewer the boss events they should be seeing via `ClientboundBossEventPacket`.
    pub fn publish_boss_bars(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if !self.common.is_logical_server() {
            return;
        }
        self.load_bossbars();
        self.update_dragon_bar_name(lp);
        if self.owns_fight(lp.common.lv.dim()) {
            // `EnderDragonFight.updateDragon`'s `setProgress`, read while the
            // fight's level is in place.
            self.fight_bar_progress(lp);
        }
        let viewers = self.boss_viewers(lp);
        let live: FxHashSet<u128> = viewers.iter().map(|v| v.uuid).collect(); // LOOKUP
        self.server.bosses.sent.retain(|id, _| live.contains(id));
        let mut out = Vec::new();
        for viewer in &viewers {
            let desired = self.boss_events_for(lp, viewer);
            let events = self.diff_boss_events(lp, viewer, desired);
            out.push((viewer, events));
        }
        self.deliver_boss_events(out);
    }
    /// `EnderDragonFight.updatePlayers`' `addPlayer` and `removePlayer`: the
    /// dragon's bar alone, sent at once to the viewers who joined or left its
    /// audience. No other bar is looked at.
    pub(in crate::game::server_side) fn publish_dragon_bar(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if !self.common.is_logical_server() {
            return;
        }
        let id = bossbar::stable_uuid(DRAGON_BAR);
        let viewers = self.boss_viewers(lp);
        let mut out = Vec::new();
        for viewer in &viewers {
            let desired = self.dragon_bar_for(lp, viewer);
            let sent = self.server.bosses.sent.entry(viewer.uuid).or_default();
            let mut events = Vec::new();
            match desired {
                Some(offer) => offer_events(sent, offer, &mut events),
                None => {
                    if sent.shift_remove(&id).is_some() {
                        events.push(play::BossEvent {
                            id,
                            action: BossAction::Remove,
                        });
                    }
                }
            }
            out.push((viewer, events));
        }
        self.deliver_boss_events(out);
    }
    /// Each viewer's events go out as packets.
    fn deliver_boss_events(&mut self, out: Vec<(&Viewer, Vec<play::BossEvent>)>) {
        let mut packets = Vec::new();
        for (viewer, events) in out {
            for event in events {
                if let Some(conn) = viewer.conn {
                    packets.push((conn, C::BossEvent(event)));
                }
            }
        }
        if packets.is_empty() {
            return;
        }
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        for (conn, packet) in &packets {
            host.hub.send_to(*conn, packet);
        }
    }
    /// The dragon's bar as `viewer` should hold it: while the viewer is in
    /// the fight's audience (`dragonEvent.getPlayers()`, which only the
    /// fight's scan changes) and the bar is visible (`setVisible(!dragonKilled)`).
    fn dragon_bar_for(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        viewer: &Viewer,
    ) -> Option<Offer> {
        let fight = self.server.levels.0.fight(lp, Dim::End)?;
        if !fight.loaded || fight.killed || !fight.hears(viewer.uuid) {
            return None;
        }
        Some(Offer {
            id: bossbar::stable_uuid(DRAGON_BAR),
            name: self
                .server
                .bosses
                .dragon_name
                .clone()
                .unwrap_or_else(|| translate_tag("entity.minecraft.ender_dragon")),
            progress: fight.bar_progress(),
            color: 0,
            overlay: 0,
            darken: false,
            music: true,
            fog: true,
            scope: Scope::Global,
        })
    }
    /// `EnderDragonFight.updateDragon`: the fight's dragon's custom name
    /// becomes the bar's, and stays after the name is removed.
    pub(in crate::game::server_side) fn update_dragon_bar_name(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        // `EnderDragon.aiStep` calls `updateDragon` only while it has AI (and
        // is alive); `kill`/`tickDeath` call it too, so a dead dragon updates.
        let ticks = lp
            .common
            .lv
            .bodies
            .dragons
            .iter()
            .next()
            .is_some_and(|(_, d)| !d.alive() || !d.no_ai);
        if !ticks || !self.is_fight_dragon(lp) {
            return;
        }
        let custom = lp
            .common
            .lv
            .bodies
            .dragons
            .iter()
            .next()
            .map(|(_, d)| d)
            .filter(|d| d.id != 0)
            .and_then(|d| self.common.persist_raw(&lp.common, d.id))
            .and_then(|raw| raw.get("CustomName"))
            .cloned();
        if let Some(custom) = custom {
            self.server.bosses.dragon_name = Some(json_to_tag(
                &sunrise_sim::entity_nbt::name_text(&custom).component(),
            ));
        }
    }
    pub fn boss_viewers(&self, lp: &crate::game::server_side::ServerTurn) -> Vec<Viewer> {
        let mut out: Vec<Viewer> = Vec::new();
        if let Some(host) = &self.server.lan {
            let players = crate::game::server_side::players::ServerPlayersRef::new(
                &self.server.players,
                &lp.common.pl,
                &lp.pl,
            );
            for g in host
                .hub
                .guests
                .iter()
                .filter(|g| g.placed && g.participates_online())
                .filter_map(|g| sunrise_sim::lan::GuestRead::of(g, &players))
            {
                if out.iter().any(|v| v.uuid == g.uuid) {
                    continue;
                }
                out.push(Viewer {
                    uuid: g.uuid,
                    ints: sunrise_sim::lan::playerdata::uuid_ints(g.uuid),
                    here: g.dimension == lp.common.lv.dim().id(),
                    conn: Some(g.conn),
                });
            }
        }
        out
    }
    /// Custom bars (`CustomBossEvents.onPlayerConnect` sends them as a player
    /// joins), then the dragon, withers and the raid.
    pub(in crate::game::server_side) fn boss_events_for(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        viewer: &Viewer,
    ) -> Vec<Offer> {
        let mut out = Vec::new();
        for b in &self.server.bosses.bars.bars {
            if !b.visible || !b.players.contains(&viewer.ints) {
                continue;
            }
            out.push(Offer {
                id: b.uuid,
                name: json_to_tag(&b.name),
                progress: b.progress(),
                color: color_index(&b.color),
                overlay: style_index(&b.style),
                darken: b.darken,
                music: b.music,
                fog: b.fog,
                scope: Scope::Global,
            });
        }
        out.extend(self.dragon_bar_for(lp, viewer));
        if viewer.here {
            let hub = self.server.lan.as_ref().map(|host| &host.hub);
            for (key, m) in lp
                .common
                .lv
                .bodies
                .mobs
                .iter()
                .filter(|(_, m)| m.species() == Species::Wither)
            {
                let Some(base) = lp.common.lv.store.base(key).filter(|b| !b.is_removed()) else {
                    continue;
                };
                let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                else {
                    continue;
                };
                // WitherBoss.startSeenByPlayer / stopSeenByPlayer: the bar's audience is `seenBy`.
                if !hub
                    .is_some_and(|hub| hub.viewer_tracks_entity(viewer.uuid, base.id.get() as i32))
                {
                    continue;
                }
                let progress = if m.extra.counter > 0 {
                    1.0 - m.extra.counter as f32 / sunrise_sim::mobs::wither::INVULNERABLE as f32
                } else {
                    (synced.health() / m.attrs.max_health).clamp(0.0, 1.0)
                };
                let name = if let Some(tag) = synced.custom_name() {
                    json_to_tag(&sunrise_sim::entity_nbt::name_text(tag).component())
                } else {
                    translate_tag("entity.minecraft.wither")
                };
                out.push(Offer {
                    id: super::lan::entity_uuid(base.id.get()),
                    name,
                    progress,
                    color: 5,
                    overlay: 0,
                    darken: true,
                    music: false,
                    fog: false,
                    scope: Scope::Level(lp.common.lv.dim()),
                });
            }
        }
        if viewer.here {
            for (id, name, progress) in self.raid_bars_at(lp, viewer.uuid) {
                out.push(Offer {
                    id: bossbar::stable_uuid(&format!("raid:{id}")),
                    name,
                    progress,
                    color: 2,
                    overlay: 2,
                    darken: false,
                    music: false,
                    fog: false,
                    scope: Scope::Level(lp.common.lv.dim()),
                });
            }
        }
        out
    }
    /// The packets that take `viewer` from what it was last sent to `desired`
    /// (`ServerBossEvent`'s broadcasts).
    pub(in crate::game::server_side) fn diff_boss_events(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        viewer: &Viewer,
        desired: Vec<Offer>,
    ) -> Vec<play::BossEvent> {
        let dim = lp.common.lv.dim();
        let sent = self.server.bosses.sent.entry(viewer.uuid).or_default();
        let mut out = Vec::new();
        let event = |id, action| play::BossEvent { id, action };
        sent.retain(|id, prev| {
            let owned = prev.scope == Scope::Global || prev.scope == Scope::Level(dim);
            let keep = !owned || desired.iter().any(|e| e.id == *id);
            if !keep {
                out.push(event(*id, BossAction::Remove));
            }
            keep
        });
        for offer in desired {
            offer_events(sent, offer, &mut out);
        }
        out
    }
}

/// The packets that take a viewer's `sent` copy of `offer`'s bar to `offer`
/// (`ServerBossEvent`'s broadcasts), and the copy updated.
fn offer_events(sent: &mut IndexMap<u128, Offer>, offer: Offer, out: &mut Vec<play::BossEvent>) {
    let event = |id, action| play::BossEvent { id, action };
    let Some(prev) = sent.get(&offer.id) else {
        out.push(event(
            offer.id,
            BossAction::Add {
                name: offer.name.clone(),
                progress: offer.progress,
                color: offer.color,
                overlay: offer.overlay,
                darken: offer.darken,
                music: offer.music,
                fog: offer.fog,
            },
        ));
        sent.insert(offer.id, offer);
        return;
    };
    let id = offer.id;
    if prev.progress != offer.progress {
        let progress = offer.progress;
        out.push(event(id, BossAction::UpdateProgress { progress }));
    }
    if prev.name != offer.name {
        let name = offer.name.clone();
        out.push(event(id, BossAction::UpdateName { name }));
    }
    if (prev.color, prev.overlay) != (offer.color, offer.overlay) {
        let (color, overlay) = (offer.color, offer.overlay);
        out.push(event(id, BossAction::UpdateStyle { color, overlay }));
    }
    if (prev.darken, prev.music, prev.fog) != (offer.darken, offer.music, offer.fog) {
        let (darken, music, fog) = (offer.darken, offer.music, offer.fog);
        out.push(event(
            id,
            BossAction::UpdateProperties { darken, music, fog },
        ));
    }
    sent.insert(id, offer);
}
/// The dragon fight's bar's id key.
const DRAGON_BAR: &str = "minecraft:ender_dragon";
pub(in crate::game::server_side) fn translate_tag(key: &str) -> Tag {
    Tag::compound([("translate", Tag::String(key.into()))])
}
pub(in crate::game::server_side) fn color_index(color: &str) -> i32 {
    bossbar::COLORS
        .iter()
        .position(|c| *c == color)
        .unwrap_or(6) as i32
}
pub(in crate::game::server_side) fn style_index(style: &str) -> i32 {
    bossbar::STYLES
        .iter()
        .position(|s| *s == style)
        .unwrap_or(0) as i32
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Global,
    Level(Dim),
}
pub struct Viewer {
    pub uuid: u128,
    pub(in crate::game) ints: [i32; 4],
    pub here: bool,
    pub(in crate::game) conn: Option<u32>,
}
/// A boss event as one viewer should see it, and as it was last sent.
pub(in crate::game) struct Offer {
    pub(in crate::game) id: u128,
    pub(in crate::game) name: Tag,
    pub(in crate::game) progress: f32,
    /// `BossBarColor` and `BossBarOverlay` ordinals.
    pub(in crate::game) color: i32,
    pub(in crate::game) overlay: i32,
    pub(in crate::game) darken: bool,
    pub(in crate::game) music: bool,
    pub(in crate::game) fog: bool,
    pub(in crate::game) scope: Scope,
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

#[cfg(any(test, feature = "test-support"))]
pub mod audience_tests {
    use std::sync::Arc;
    use sunrise_protocol::packets::configuration::ClientInformation;
    use sunrise_sim::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};

    pub fn add_real_and_fake(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        lp.common.pl.player.clear();
        let config = HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 10,
            simulation_distance: 10,
            allow_flight: false,
            seed: 0,
            max_players: 20,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        };
        game.lan_host(
            lp,
            super::super::lan::LanSettings {
                port: 0,
                guest_commands: false,
                force_game_mode: false,
            },
            NetConfig {
                announce: false,
                ..NetConfig::lan(0, "audience-test".into(), 20)
            },
            config,
        )
        .unwrap();
        let host = game.server.lan.as_mut().unwrap();
        let conn = host.hub.lan.shared.next_id().unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut real = Guest::new(
            sunrise_sim::lan::TestSlab::new().alloc(),
            Joined {
                conn,
                uuid: 1,
                name: "real".into(),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: String::new(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::default(),
                address: ([127, 0, 0, 1], 1).into(),
                expected: false,
            },
            1,
            [0.0, 100.0, 0.0],
            10,
        );
        real.placed = true;
        real.player = sunrise_sim::lan::PlayerSlab::allocate(
            &mut game.server.players,
            sunrise_sim::lan::ActorIdentity {
                conn: real.conn,
                uuid: real.uuid,
                entity_id: real.entity_id,
                fake: real.is_fake(),
                name: real.name.as_str().into(),
            },
        )
        .unwrap();
        game.server
            .players
            .get_mut(real.player)
            .unwrap()
            .body_parts()
            .seed([0.0, 100.0, 0.0]);
        host.hub.guests.push(real, &mut game.server.players);
        // The real guest took entity id 1: the fake made next takes the one after it.
        game.server.next_entity = game.server.next_entity.max(1);
        use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
        let dim = lp.common.lv.dim().id();
        let level = game.level(lp, dim).unwrap();
        game.fake_player(lp, level, 2, "fake").unwrap();
        let guests = &game.server.lan.as_ref().unwrap().hub.guests;
        let fake = guests.iter().find(|g| g.uuid == 2).unwrap().player;
        game.server
            .players
            .get_mut(fake)
            .unwrap()
            .body_parts()
            .body
            .set_position([0.0, 100.0, 0.0]);
    }
}

#[cfg(test)]
pub(in crate::game) mod listing_tests {
    use super::*;

    fn ids(state: &BossState) -> Vec<&str> {
        state
            .listed_bars()
            .into_iter()
            .map(|bar| bar.id.as_str())
            .collect()
    }

    #[test]
    fn bossbar_listing_uses_identifier_hash_order_and_current_names() {
        let mut state = BossState::default();
        state.add_bar("audit:test", sb::literal("Title"));
        state.bars.get_mut("audit:test").unwrap().name = sb::literal("Other");
        state.add_bar("audit:second", sb::literal("Second"));
        assert_eq!(ids(&state), ["audit:second", "audit:test"]);
        let names: Vec<_> = state
            .listed_bars()
            .into_iter()
            .map(|b| b.name.clone())
            .collect();
        assert_eq!(names, [sb::literal("Second"), sb::literal("Other")]);
    }

    #[test]
    fn bossbar_listing_retains_resize_history_after_removals() {
        let mut state = BossState::default();
        state.add_bar("audit:test", sb::literal("Title"));
        state.add_bar("audit:second", sb::literal("Second"));
        for i in 0..11 {
            state.add_bar(&format!("audit:bar{i}"), sb::literal("Extra"));
        }
        for i in 0..11 {
            state.remove_bar(&format!("audit:bar{i}"));
        }
        // After the 13th put, HashMap keeps its 32-slot table. These keys
        // occupy buckets 11 and 24, rather than buckets 11 and 8 at size 16.
        assert_eq!(ids(&state), ["audit:test", "audit:second"]);
        state.remove_bar("audit:test");
        state.remove_bar("audit:second");
        assert!(ids(&state).is_empty());
        state.add_bar("audit:test", sb::literal("Again"));
        state.add_bar("audit:second", sb::literal("Second"));
        assert_eq!(ids(&state), ["audit:test", "audit:second"]);
    }

    #[test]
    fn bossbar_listing_rebuilds_for_the_loaded_store() {
        let mut state = BossState::default();
        state.bars.add("audit:test", sb::literal("Title"));
        state.bars.add("audit:second", sb::literal("Second"));
        state.rebuild_listing();
        assert_eq!(ids(&state), ["audit:second", "audit:test"]);
    }
}
