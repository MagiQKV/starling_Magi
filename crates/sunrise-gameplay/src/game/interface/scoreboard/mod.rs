//! The scoreboard in the running game: saved data, criteria that follow the
//! player (health, food, xp, deaths, kills, statistics), score holders for
//! entities, the selector options `scores=`, `team=` and `tag=`, the
//! commands' [`Env`] and the sidebar.
use super::chat_common::PLAYER_NAME;
use mod_api::EntityTags;
use std::collections::HashSet;
use sunrise_core::nbt::Tag;
use sunrise_gameplay_common::game::commands_common::{Target, entity_key_of, entity_uuid_of};
use sunrise_gameplay_common::game::scoreboard_common::{
    Recorded, pet_team, root_owner, tame_owner,
};
use sunrise_gameplay_common::stats::{StatScoreChange, StatScoreOp};
#[allow(unused_imports)]
use {
    sunrise_command::Context, sunrise_command::args::IntRange, sunrise_command::args::Selector,
    sunrise_game_data::scoreboard as sb, sunrise_game_data::scoreboard::Comp,
    sunrise_game_data::scoreboard::Scoreboard, sunrise_game_data::scoreboard::literal,
    sunrise_game_data::text::Text, sunrise_level::profile_lookup::TabPlayer,
    sunrise_sim::lan::guest::Guest, sunrise_sim::lan::playerdata::ints_uuid,
    sunrise_sim::save::uuid_from_text, sunrise_sim::save::uuid_text, sunrise_sim::scoreboard_cmd,
    sunrise_sim::scoreboard_cmd::Env, sunrise_sim::scoreboard_cmd::Holder,
};

pub(in crate::game::server_side) fn in_range(v: i32, (lo, hi): IntRange) -> bool {
    lo.is_none_or(|l| v >= l) && hi.is_none_or(|h| v <= h)
}

/// The id of a target whose scoreboard name is a UUID it is given when first asked for (an
/// orb's registered identity included).
pub(in crate::game::server_side) fn gives_uuid(t: Target) -> Option<u32> {
    match t {
        Target::Mob(id)
        | Target::Item(id)
        | Target::Stand(id)
        | Target::Frame(id)
        | Target::Painting(id)
        | Target::Boat(id)
        | Target::Cart(id)
        | Target::Crystal(id)
        | Target::Dragon(id)
        | Target::Tnt(id)
        | Target::Cushion(id)
        | Target::Falling(id)
        | Target::Rocket(id)
        | Target::Trident(id)
        | Target::Other(id)
        | Target::Fangs(id)
        | Target::Cloud(id)
        | Target::Bolt(id)
        | Target::General(id)
        | Target::Hook(id)
        | Target::Eye(id)
        | Target::Orb(id) => Some(id),
        _ => None,
    }
}

const SCOREBOARD: &str = "data/minecraft/scoreboard.dat";
const WORLD_BORDER: &str = "data/minecraft/world_border.dat";

impl crate::game::ServerGame<'_> {
    /// `data/minecraft/scoreboard.dat` of the world.
    pub(in crate::game::server_side) fn scoreboard_rel() -> sunrise_sim::save::root::RelPath {
        crate::game::server_side::world_session::rel(SCOREBOARD)
    }
    /// `ServerLevel.getWorldBorder`'s file: each dimension's own
    /// `data/minecraft/world_border.dat`.
    pub(in crate::game::server_side) fn border_rel(
        dim: super::Dim,
    ) -> sunrise_sim::save::root::RelPath {
        crate::game::server_side::world_session::dimension_rel(dim.id(), WORLD_BORDER)
    }
    /// The border `dim`'s level saved. The Overworld also reads the root file older Sunrise
    /// builds wrote for their one shared border; the other levels start from the default.
    pub(in crate::game::server_side) fn load_border(
        &self,
        dim: super::Dim,
    ) -> sunrise_level::worldborder::WorldBorder {
        let mut root = self.read_world_dat(&Self::border_rel(dim));
        if root.is_none() && dim == super::Dim::Overworld {
            root = self.read_world_dat(&crate::game::server_side::world_session::rel(WORLD_BORDER));
        }
        if let Some(data) = root.as_ref().and_then(|root| root.get("data")) {
            match sunrise_level::worldborder::WorldBorder::unpack(data) {
                Ok(border) => return border,
                Err(error) => log::warn!("invalid saved world border in {}: {error}", dim.id()),
            }
        }
        sunrise_level::worldborder::WorldBorder::default()
    }
    /// Save the border of the level in place (`SavedData`, one per level).
    pub(in crate::game::server_side) fn save_border(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) {
        if !self.common.score.loaded || !self.common.is_logical_server() {
            return;
        }
        if lp.common.lv.border != sunrise_level::worldborder::WorldBorder::default()
            && let Err(e) = self.write_world_dat(
                &Self::border_rel(lp.common.lv.dim()),
                Tag::compound([
                    ("data", lp.common.lv.border.pack()),
                    ("DataVersion", Tag::Int(sunrise_world::DATA_VERSION)),
                ]),
            )
        {
            log::warn!(
                "the world border of {} was not written: {e}",
                lp.common.lv.dim().id()
            );
        }
    }
    /// `ScoreboardSaveData` read from `data/minecraft/scoreboard.dat`.
    pub fn load_scoreboard(&mut self) {
        if self.common.score.loaded || !self.common.is_logical_server() {
            return;
        }
        self.common.score.loaded = true;
        if let Some(root) = self.read_world_dat(&Self::scoreboard_rel())
            && let Some(data) = root.get("data")
        {
            self.common.score.replace_board(Scoreboard::unpack(data));
        }
        if let Ok(root) = self.server.session.0.root() {
            self.common.score.storage =
                sunrise_sim::command_storage::CommandStorage::load_bound(root);
            self.common.score.stopwatches = sunrise_sim::stopwatches::Stopwatches::load_bound(root);
        } else {
            self.common.score.storage = Default::default();
            self.common.score.stopwatches = Default::default();
        }
        self.sync_score_registries();
    }
    pub fn save_scoreboard(&mut self) {
        if !self.common.score.loaded || !self.common.is_logical_server() {
            return;
        }
        if let Ok(root) = self.server.session.0.root() {
            let score = &mut self.common.score;
            score.storage.save_bound(root);
            score.stopwatches.save_bound(root);
        }
        // The border is saved with its level (`save_level`).
        let rel = Self::scoreboard_rel();
        let board = &self.common.score.board;
        if board == &Scoreboard::default() && !self.world_file_exists(&rel) {
            return;
        }
        if let Err(e) = self.write_world_dat(
            &rel,
            Tag::compound([
                ("data", board.pack()),
                ("DataVersion", Tag::Int(sunrise_world::DATA_VERSION)),
            ]),
        ) {
            log::warn!("the scoreboard was not written: {e}");
        }
    }
    /// The names commands complete: objectives, teams and tracked holders.
    pub(in crate::game) fn sync_score_registries(&mut self) {
        let board = &self.common.score.board;
        let reg = &mut self.common.ui.registries;
        reg.objectives = board.objectives.iter().map(|o| o.name.clone()).collect();
        // Trigger objectives: the locks `/trigger` and `scoreboard players enable` complete from.
        reg.trigger_scores.clear();
        for o in board.objectives.iter().filter(|o| o.criteria == "trigger") {
            let locks = board
                .scores
                .iter()
                .filter_map(|(holder, s)| s.get(&o.name).map(|s| (holder.clone(), s.locked)))
                .collect();
            reg.trigger_scores.insert(o.name.clone(), locks);
        }
        reg.trigger_objectives = reg
            .trigger_scores
            .iter()
            .filter(|(_, locks)| locks.get(PLAYER_NAME) == Some(&false))
            .map(|(o, _)| o.clone())
            .collect();
        reg.teams = board.teams().iter().map(|t| t.name.clone()).collect();
        reg.tracked = board.tracked();
        reg.storages = self.common.score.storage.keys();
        reg.stopwatches = self.common.score.stopwatches.ids();
    }

    // ---- score holders ---------------------------------------------------

    /// `ScoreHolder.getScoreboardName`: the player's name, an entity's UUID.
    pub fn holder_name(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
    ) -> Option<String> {
        match gives_uuid(t) {
            Some(id) => {
                let uuid = self.uuid_for(lp, id);
                lp.common.lv.persist.track_scored(id, uuid);
                Some(uuid_text(uuid))
            }
            None => self.existing_holder_name(lp, t),
        }
    }
    /// [`holder_name`](Self::holder_name) without giving a UUID to an entity that has none: its
    /// name on the board, if it could have a score yet.
    pub(in crate::game::server_side) fn existing_holder_name(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        t: Target,
    ) -> Option<String> {
        match t {
            Target::Player => Some(self.acting_player_name(lp).to_owned()),
            Target::Guest(conn) => self.command_guest(conn).map(|g| g.name.clone()),
            // It keeps its UUID with itself.
            Target::Spawner(id) => entity_key_of(&lp.common.lv.store, id)
                .and_then(|key| lp.common.lv.bodies.ominous_spawners.get(key))
                .map(|s| uuid_text(s.uuid)),
            Target::Knot(id) => entity_uuid_of(&lp.common.lv.store, id).map(uuid_text),
            // Projectiles have no UUID here.
            Target::Projectile(_) | Target::DragonPart(_) => None,
            other => {
                let id = gives_uuid(other)?;
                entity_key_of(&lp.common.lv.store, id)
                    .and_then(|key| lp.common.lv.store.base(key))
                    .map(|base| uuid_text(base.uuid))
            }
        }
    }
    pub(in crate::game::server_side) fn holder_for(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        t: Target,
    ) -> Option<Holder> {
        let name = self.holder_name(lp, t)?;
        let shown = feedback_name(self.target_name(lp, t), &name);
        Some(Holder {
            display: Some(literal(&shown.plain())),
            text: shown,
            name,
        })
    }
    /// The entity with the given scoreboard name.
    pub(in crate::game::server_side) fn target_of_holder(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        name: &str,
    ) -> Option<Target> {
        // `PlayerList.getPlayerByName` (any case); a mod's nicknames are not scoreboard names.
        if lp.common.pl.player.is_some() && name.eq_ignore_ascii_case(self.acting_player_name(lp)) {
            return Some(Target::Player);
        }
        if let Some(g) = self
            .command_players(lp)
            .find(|g| g.name.eq_ignore_ascii_case(name))
        {
            return Some(Target::Guest(g.conn));
        }
        let uuid = uuid_from_text(name).filter(|_| name.len() == 36)?;
        self.target_with_uuid(lp, uuid)
    }
    /// The saved compound read by commands and native entity handles.
    pub(in crate::game) fn saved_entity_compound<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        t: Target,
    ) -> Option<&'a Tag> {
        match t {
            Target::Mob(id)
            | Target::Item(id)
            | Target::Stand(id)
            | Target::Frame(id)
            | Target::Painting(id)
            | Target::Boat(id)
            | Target::Cart(id)
            | Target::Tnt(id)
            | Target::Cushion(id)
            | Target::Orb(id)
            | Target::Projectile(id)
            | Target::Crystal(id)
            | Target::Dragon(id)
            | Target::Rocket(id)
            | Target::General(id)
            | Target::Trident(id)
            | Target::Other(id)
            | Target::Fangs(id)
            | Target::Cloud(id)
            | Target::Bolt(id)
            | Target::Eye(id)
            | Target::Hook(id) => self.common.persist_raw(&lp.common, id),
            Target::DragonPart(_) => None,
            Target::Player => lp.pl.data.persistent.as_ref(),
            // A server's player: the saved compound the guest's file is written from.
            Target::Guest(conn) => self
                .command_guest_read(lp, conn)
                .and_then(|g| g.progress.data.persistent.as_ref()),
            Target::Spawner(id) => entity_key_of(&lp.common.lv.store, id)
                .and_then(|key| lp.common.lv.bodies.ominous_spawners.get(key))
                .and_then(|s| s.raw.as_deref()),
            Target::Falling(id) => entity_key_of(&lp.common.lv.store, id)
                .and_then(|key| lp.common.lv.bodies.falling.get(key))
                .and_then(|f| f.saved.as_ref().map(|s| &s.1)),
            // A natural knot keeps no saved compound: it has no tags.
            Target::Knot(_) => None,
        }
    }

    /// The saved `Tags` list read by commands and native entity handles.
    pub(in crate::game::server_side) fn saved_entity_tags<'a>(
        &'a self,
        lp: &'a crate::game::server_side::ServerTurn,
        t: Target,
    ) -> EntityTags<'a> {
        let raw = self.saved_entity_compound(lp, t);
        let tags = match raw.and_then(|r| r.get("Tags")) {
            Some(Tag::List(tags)) => tags.as_slice(),
            _ => &[],
        };
        mod_api::__private::game::borrow_entity_tags(tags)
    }

    /// The live tags `/tag` and the selector read, including those added since the last save.
    pub fn tags_of(&self, lp: &crate::game::server_side::ServerTurn, t: Target) -> Vec<String> {
        self.live_tags_of(lp, t)
    }

    /// The selector options that need the scoreboard or entity data: which
    /// of `candidates` pass `scores=`, `team=` and `tag=`.
    pub(in crate::game) fn selector_extra_filter(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        candidates: &[Target],
        s: &Selector,
    ) -> HashSet<Target> {
        let mut pass = HashSet::new();
        let needs_holder = !s.scores.is_empty() || !s.teams.is_empty();
        for &t in candidates {
            let mut ok = true;
            if needs_holder {
                let holder = self.holder_name(lp, t);
                for (objective, range) in &s.scores {
                    let value = holder
                        .as_deref()
                        .and_then(|h| self.common.score.board.score(h, objective))
                        .map(|score| score.value);
                    if !value.is_some_and(|v| in_range(v, *range)) {
                        ok = false;
                    }
                }
                // TamableAnimal.getTeam: a tamed pet with no team of its own
                // answers with its root owner's.
                let team = match t {
                    Target::Mob(id) => self.mob_team(lp, id).map(|t| t.name.clone()),
                    _ => holder
                        .as_deref()
                        .and_then(|h| self.common.score.board.players_team(h))
                        .map(|t| t.name.clone()),
                };
                for (want, negated) in &s.teams {
                    let matches = match &team {
                        Some(name) => name == want,
                        None => want.is_empty(),
                    };
                    if matches == *negated {
                        ok = false;
                    }
                }
            }
            if !s.tags.is_empty() {
                let tags = self.tags_of(lp, t);
                for (tag, negated) in &s.tags {
                    let has = if tag.is_empty() {
                        // EntitySelectorOptions' empty-name predicate (lambda$bootStrap$43).
                        tags.is_empty()
                    } else {
                        tags.contains(tag)
                    };
                    if has == *negated {
                        ok = false;
                    }
                }
            }
            if ok && !s.nbt.is_empty() {
                // NbtPredicate: the entity's saved data contains the pattern.
                let data = self.command_target_nbt(lp, t);
                for (pattern, negated) in &s.nbt {
                    let matches = match (&data, sunrise_core::nbt::parse_snbt(pattern)) {
                        (Some(d), Ok((p, _))) => {
                            sunrise_game_data::nbt_path::compare_nbt(&p, Some(d))
                        }
                        _ => false,
                    };
                    if matches == *negated {
                        ok = false;
                    }
                }
            }
            if ok && !s.predicates.is_empty() {
                // EntityPredicates: the datapack predicate with the entity as
                // `this` and the entity's position as origin.
                let view = self.entity_view_of(lp, t);
                let origin = self.target_position(lp, t).unwrap_or_default();
                for (id, negated) in &s.predicates {
                    // EntitySelectorOptions rejects a missing registry entry
                    // before applying the predicate's negation.
                    let Some(json) = self.server.fns.0.store.predicates.get(id) else {
                        ok = false;
                        break;
                    };
                    let matches = self.conditions_hold(lp, json, Some(&view), origin);
                    if matches == *negated {
                        ok = false;
                    }
                }
            }
            if ok && !s.advancements.is_empty() {
                ok = self.advancements_match(lp, t, &s.advancements);
            }
            if ok {
                pass.insert(t);
            }
        }
        pass
    }

    /// `advancements=` of a selector, against the selected player's progress.
    pub(in crate::game::server_side) fn advancements_match(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        target: Target,
        wanted: &[(String, sunrise_command::args::AdvCondition)],
    ) -> bool {
        use sunrise_command::args::AdvCondition;
        let progress = match target {
            Target::Player => &lp.common.pl.adv_progress,
            Target::Guest(conn) => match self.command_guest_read(lp, conn) {
                Some(guest) => guest.progress.advancements,
                None => return false,
            },
            _ => return false,
        };
        wanted.iter().all(|(id, cond)| {
            let Some(a) = self.common.adv.tree.get(id) else {
                return false;
            };
            match cond {
                AdvCondition::Done(want) => progress.done(a) == *want,
                AdvCondition::Criteria(list) => list.iter().all(|(c, want)| {
                    a.criteria.iter().any(|criterion| criterion.name == *c)
                        && progress.has(id, c) == *want
                }),
            }
        })
    }

    // ---- criteria ----------------------------------------------------------

    /// `ServerPlayer.awardStat` and `ServerPlayer.resetStat`: the objectives of
    /// each changed statistic's criteria follow it for the player `name`.
    pub(in crate::game::server_side) fn stat_criteria_changed(
        &mut self,
        name: &str,
        events: Vec<StatScoreChange>,
    ) {
        if self.common.score.board.objectives.is_empty() {
            return;
        }
        for (ty, key, op) in events {
            let criteria = sb::stat_criteria(&ty, &key);
            if self.common.score.board.has_objectives_for(&criteria) {
                self.journal_scoreboard();
                self.common
                    .score
                    .board
                    .for_all_objectives(&criteria, name, |v| match op {
                        StatScoreOp::Add(amount) => v.wrapping_add(amount),
                        StatScoreOp::Set(value) => value,
                    });
            }
        }
    }
    /// `ServerScoreboard`'s packets: each placed player's client is sent
    /// what changed on the board since it was last sent it (all of it on
    /// joining), lan/scoreboard.rs.
    pub fn lan_sync_scoreboard(&mut self) {
        if self
            .server
            .lan
            .as_ref()
            .is_none_or(|host| host.hub.guests.iter().all(|g| !g.placed))
        {
            return;
        }
        self.load_scoreboard();
        let Some(host) = self.server.lan.as_mut() else {
            return;
        };
        let board = &self.common.score.board;
        host.hub.teams.clear();
        host.hub.teams.extend_from_slice(board.teams());
        let view = sunrise_sim::lan::scoreboard::View::of(board);
        host.hub.guests.update_all(|g| {
            if g.placed {
                g.sync_scoreboard(&view, board);
            }
        });
    }
    /// `ServerPlayer.doTick` score updates and the statistic criteria.
    pub fn tick_scoreboard(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        self.load_scoreboard();
        let events = std::mem::take(&mut lp.common.pl.stats.events);
        self.stat_criteria_changed(PLAYER_NAME, events);
        let mut rec = std::mem::take(&mut self.common.score.recorded);
        self.record_player_scores(lp, &mut rec);
        self.common.score.recorded = rec;
        if self.common.ticks.is_multiple_of(20) {
            self.sync_score_registries();
        }
    }
    /// `ServerPlayer.doTick`'s `updateScoreForCriteria` calls for the acting
    /// player (the host's own, or a guest swapped in): the health, food, air,
    /// armor, experience and level objectives follow what changed since `rec`.
    pub(in crate::game::server_side) fn record_player_scores(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        rec: &mut Recorded,
    ) {
        self.load_scoreboard();
        if self.common.score.board.objectives.is_empty() {
            return;
        }
        let display = self.player_display_comp(lp);
        let name = self.acting_player_name(lp).to_owned();
        let Some(p) = lp.common.pl.player.as_mut() else {
            return;
        };
        let health_and_absorption = p.health.health() + p.health.absorption();
        let food = p.health.food.food;
        let air = p.air;
        // getArmorValue: the armor attribute rounded down.
        let armor = p
            .attribute("minecraft:armor")
            .or_else(|_| p.attribute("armor"))
            .unwrap_or(0.0)
            .floor() as i32;
        let board = &mut self.common.score.board;
        if rec.health_and_absorption != Some(health_and_absorption) {
            rec.health_and_absorption = Some(health_and_absorption);
            let value = health_and_absorption.ceil() as i32;
            board.for_all_objectives_with(sb::CRITERIA_HEALTH, &name, Some(&display), |_| value);
        }
        let (xp, level) = (lp.common.pl.experience.total, lp.common.pl.experience.level);
        for (criteria, value) in rec.changed_scores(food, air, armor, xp, level) {
            board.for_all_objectives_with(criteria, &name, Some(&display), |_| value);
        }
    }
    /// `ServerPlayer.die`: the acting player's `deathCount` objectives go up by one.
    pub(in crate::game::server_side) fn score_player_died(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let display = self.player_display_comp(lp);
        let me = self.acting_player_name(lp).to_owned();
        self.common.score.board.for_all_objectives_with(
            sb::CRITERIA_DEATH_COUNT,
            &me,
            Some(&display),
            |v| v.wrapping_add(1),
        );
    }
    /// `ServerPlayer.awardKillScore`: total kills, the player kills and the
    /// team kill counts, for the victim `victim`.
    pub(in crate::game) fn score_player_killed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        victim: Target,
    ) {
        let name = self.holder_name(lp, victim);
        self.score_player_killed_named(
            lp,
            name,
            matches!(victim, Target::Player | Target::Guest(_)),
        );
    }
    /// [`score_player_killed`](Self::score_player_killed) with the victim's
    /// scoreboard name at hand.
    pub(in crate::game::server_side) fn score_player_killed_named(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        victim_name: Option<String>,
        player: bool,
    ) {
        let killer = self.acting_player_name(lp).to_owned();
        self.score_player_kill_for(&killer, victim_name.as_deref(), player);
    }

    /// `ServerPlayer.awardKillScore` uses the killer as score holder, even
    /// when the body installed for `ServerPlayer.die` belongs to the victim.
    pub(in crate::game::server_side) fn score_player_kill_for(
        &mut self,
        killer: &str,
        victim: Option<&str>,
        player: bool,
    ) {
        let display = self.player_score_display(killer);
        let board = &mut self.common.score.board;
        let inc = |v: i32| v.wrapping_add(1);
        board.for_all_objectives_with(sb::CRITERIA_TOTAL_KILLS, killer, Some(&display), inc);
        if player {
            board.for_all_objectives_with(sb::CRITERIA_PLAYER_KILLS, killer, Some(&display), inc);
        }
        let color_of =
            |board: &Scoreboard, name: &str| board.players_team(name).and_then(|t| t.color.clone());
        if let Some(victim) = victim {
            if let Some(color) = color_of(board, victim) {
                let criteria = format!("teamkill.{color}");
                board.for_all_objectives_with(&criteria, killer, Some(&display), inc);
            }
            if let Some(color) = color_of(board, killer) {
                let criteria = format!("killedByTeam.{color}");
                board.for_all_objectives(&criteria, victim, inc);
            }
        }
    }

    // ---- teams in gameplay -----------------------------------------------------

    /// `TamableAnimal.getTeam` of a mob or another player: its own team, else,
    /// when it is a tamed pet, its root owner's.
    pub(in crate::game) fn mob_team(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<&sb::Team> {
        if self.common.score.board.teams().is_empty() {
            return None;
        }
        // The mob is looked up only when its own name has no team: the
        // owner's team is the fallback.
        self.team_with_owner(lp, id, || {
            entity_key_of(&lp.common.lv.store, id)
                .and_then(|key| lp.common.lv.bodies.mobs.get(key))
                .and_then(tame_owner)
        })
    }
    /// `mob_team_of` while the mob tick has lent its mobs out of `Game`.
    pub(in crate::game::server_side) fn mob_team_scoped(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        m: sunrise_sim::mobs::MobRead<'_>,
        actor: sunrise_sim::mobs::MobRead<'_>,
        world: &sunrise_sim::mobs::MobWorld<'_>,
    ) -> Option<&sb::Team> {
        if self.common.score.board.teams().is_empty() {
            return None;
        }
        let own = self.scoreboard_name(m.base.id.get(), m.base.uuid);
        if let Some(team) = self.common.score.board.players_team(&own) {
            return Some(team);
        }
        let owner = tame_owner(m.mob)?;
        let loaned = |uuid: [i32; 4]| {
            let id = lp
                .common
                .lv
                .store
                .by_uuid(ints_uuid(uuid))
                .and_then(|occupant| occupant.entity_key())
                .and_then(|key| lp.common.lv.store.base(key))?
                .id
                .get();
            if id == actor.base.id.get() {
                (!actor.base.is_removed()).then_some(actor)
            } else {
                world
                    .live_mobs
                    .and_then(|mobs| mobs.find(id))
                    .filter(|r| !r.base.is_removed())
            }
        };
        let root = root_owner(owner, |uuid| {
            if let Some(r) = loaned(uuid) {
                return tame_owner(r.mob);
            }
            let Target::Mob(id) = self.target_by_uuid(lp, ints_uuid(uuid))? else {
                return None;
            };
            self.mob_object(lp, id).and_then(tame_owner)
        });
        let owner_name = if let Some(r) = loaned(root) {
            self.scoreboard_name(r.base.id.get(), root)
        } else {
            match self.target_by_uuid(lp, ints_uuid(root))? {
                Target::Player => self.acting_player_name(lp).to_owned(),
                Target::Guest(conn) => self.command_guest(conn)?.name.clone(),
                Target::Mob(id) => self.scoreboard_name(id, root),
                _ => uuid_text(root),
            }
        };
        pet_team(&self.common.score.board, &own, Some(&owner_name))
    }
    pub(in crate::game) fn player_team(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<&sb::Team> {
        self.common
            .score
            .board
            .players_team(self.acting_player_name(lp))
    }
    /// `Player.getDisplayName`: the name with the team's prefix, suffix and colour.
    pub(in crate::game::server_side) fn player_display_comp(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Comp {
        self.player_score_display(self.acting_player_name(lp))
    }
    pub(in crate::game::server_side) fn player_score_display(&self, name: &str) -> Comp {
        let display = literal(name);
        match self.common.score.board.players_team(name) {
            Some(t) => t.formatted_name_comp(&display),
            None => display,
        }
    }
    pub(in crate::game::server_side) fn player_display_text(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Text {
        let name = Text::literal(self.acting_player_name(lp));
        match self.player_team(lp) {
            Some(t) => t.formatted_name(name),
            None => name,
        }
    }

    // ---- commands ------------------------------------------------------------

    /// The scoreboard names a score holder argument resolves to.
    pub(in crate::game::server_side) fn score_holder_names(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        ctx: &Context,
        name: &str,
        default_wildcard: bool,
    ) -> super::commands::R<Vec<String>> {
        let mut env = GameEnv {
            g: self,
            lp: &mut *lp,
        };
        Ok(
            scoreboard_cmd::holders(ctx, name, &mut env, default_wildcard)?
                .into_iter()
                .map(|h| h.name)
                .collect(),
        )
    }
    pub(in crate::game::server_side) fn cmd_scoreboard(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: &str,
        ctx: &Context,
    ) -> super::commands::R<i32> {
        let mut env = GameEnv {
            g: self,
            lp: &mut *lp,
        };
        let result = scoreboard_cmd::execute(id, ctx, &mut env)
            .unwrap_or_else(|| Err(sunrise_command::CommandError::tr("command.failed", &[])));
        self.sync_score_registries();
        result
    }
    /// ComponentUtils.updateForEntity for the pieces scoreboards store:
    /// `selector` and `score` components become their text.
    pub(in crate::game::server_side) fn resolve_component(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        c: Comp,
    ) -> Comp {
        match c {
            Comp::Object(mut o) => {
                if let Some(sel) = o.get("selector").and_then(Comp::as_str).map(str::to_owned) {
                    let text = self.resolve_selector_text(lp, &sel);
                    o.remove("selector");
                    o.insert("text".into(), Comp::String(text));
                } else if let Some(score) = o.get("score").cloned() {
                    let name = score.get("name").and_then(Comp::as_str).unwrap_or("");
                    let objective = score.get("objective").and_then(Comp::as_str).unwrap_or("");
                    let name = if name == "*" { PLAYER_NAME } else { name };
                    let text = self
                        .common
                        .score
                        .board
                        .score(name, objective)
                        .map_or_else(String::new, |s| s.value.to_string());
                    o.remove("score");
                    o.insert("text".into(), Comp::String(text));
                }
                for key in ["extra", "with"] {
                    if let Some(Comp::Array(list)) = o.remove(key) {
                        let list = list
                            .into_iter()
                            .map(|c| self.resolve_component(lp, c))
                            .collect();
                        o.insert(key.into(), Comp::Array(list));
                    }
                }
                Comp::Object(o)
            }
            Comp::Array(list) => Comp::Array(
                list.into_iter()
                    .map(|c| self.resolve_component(lp, c))
                    .collect(),
            ),
            other => other,
        }
    }
    pub(in crate::game::server_side) fn resolve_selector_text(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        raw: &str,
    ) -> String {
        let mut reader = sunrise_command::Reader::new(raw);
        let ty = sunrise_command::args::ArgType::Entity {
            single: false,
            players: false,
        };
        let Ok(sunrise_command::Arg::Entity(sel)) =
            ty.parse(&mut reader, &self.common.ui.registries)
        else {
            return raw.to_owned();
        };
        let names: Vec<String> = self
            .select(lp, &sel)
            .into_iter()
            .map(|t| self.target_name(lp, t).plain())
            .collect();
        names.join(", ")
    }

    // ---- the sidebar -----------------------------------------------------------
}

impl crate::game::server_side::ServerAtRef<'_, '_> {
    /// `Entity.getTeam` of anyone in the level, resolved live at each query.
    pub fn teams_view(&self) -> sunrise_sim::mobs::teams::TeamsView<'_> {
        sunrise_sim::mobs::teams::TeamsView::new(&self.g.common.score.board, self)
    }
}

impl sunrise_sim::mobs::teams::ActorTeams for crate::game::server_side::ServerAtRef<'_, '_> {
    fn acting_player_name(&self) -> &str {
        self.g.acting_player_name(self.lp)
    }

    fn player_name(&self, id: u32) -> Option<&str> {
        if !self.g.server.players.actor_fake()
            && self
                .lp
                .common
                .pl
                .player
                .as_ref()
                .and_then(|p| u32::try_from(p.entity_id).ok())
                == Some(id)
        {
            return Some(self.g.acting_player_name(self.lp));
        }
        self.g
            .server
            .lan
            .iter()
            .flat_map(|lan| &lan.hub.guests)
            .find(|g| !g.is_fake() && u32::try_from(g.entity_id).ok() == Some(id))
            .map(|g| g.name.as_str())
    }

    fn entity_uuid(&self, id: u32) -> Option<[i32; 4]> {
        entity_uuid_of(&self.lp.common.lv.store, id)
    }

    fn tame_owner(&self, id: u32) -> Option<[i32; 4]> {
        entity_key_of(&self.lp.common.lv.store, id)
            .and_then(|key| self.lp.common.lv.bodies.mobs.get(key))
            .and_then(tame_owner)
    }

    fn holder_by_uuid(&self, uuid: [i32; 4]) -> Option<sunrise_sim::mobs::teams::TeamHolder<'_>> {
        use sunrise_sim::mobs::teams::TeamHolder;
        match self.g.target_by_uuid(self.lp, ints_uuid(uuid))? {
            Target::Player => Some(TeamHolder::Player(self.g.acting_player_name(self.lp))),
            Target::Guest(conn) => Some(TeamHolder::Player(&self.g.command_guest(conn)?.name)),
            Target::Mob(id) => Some(TeamHolder::Entity(id)),
            _ => None,
        }
    }
}

/// The host and guests that have entered the world, rebuilt from live state.
#[cfg(test)]
pub(in crate::game) fn local_tab_players(
    me: TabPlayer,
    guests: &[Guest],
    records: &impl sunrise_sim::lan::PlayerRecords,
) -> Vec<TabPlayer> {
    let mut players = vec![me];
    players.extend(guests.iter().filter(|g| g.placed).map(|g| {
        let mut player = TabPlayer::new(g.uuid, &g.name);
        player.game_mode = records
            .mode_view(g.player)
            .map_or(0, |mode| mode.game_mode());
        player.latency = g.latency.load(std::sync::atomic::Ordering::Relaxed);
        player
    }));
    players
}

/// `ScoreHolder.getFeedbackDisplayName`: the holder's display name with its
/// hover replaced by `HoverEvent.ShowText` of its scoreboard name (a player's
/// name, an entity's UUID string); the insertion stays.
pub(in crate::game::server_side) fn feedback_name(display: Text, scoreboard_name: &str) -> Text {
    let mut component = display.component();
    if let serde_json::Value::Object(o) = &mut component {
        o.insert(
            "hover_event".into(),
            serde_json::json!({"action": "show_text", "value": scoreboard_name}),
        );
    }
    display.with_component(component)
}

/// `TriggerCommand.suggestObjectives`: the trigger objectives `holder` has an
/// unlocked score in.
pub(in crate::game::server_side) fn trigger_objectives_for(
    board: &Scoreboard,
    holder: &str,
) -> Vec<String> {
    let mut names: Vec<String> = board
        .objectives
        .iter()
        .filter(|o| o.criteria == "trigger")
        .filter(|o| board.score(holder, &o.name).is_some_and(|s| !s.locked))
        .map(|o| o.name.clone())
        .collect();
    names.sort();
    names
}

/// The commands' view of the game.
pub(in crate::game) struct GameEnv<'a, 'b> {
    pub(in crate::game) g: &'a mut crate::game::ServerGame<'b>,
    pub lp: &'a mut crate::game::server_side::ServerTurn,
}
impl Env for GameEnv<'_, '_> {
    fn sb(&self) -> &Scoreboard {
        &self.g.score.board
    }
    fn sb_mut(&mut self) -> &mut Scoreboard {
        &mut self.g.score.board
    }
    fn select(&mut self, selector: &Selector) -> Vec<Holder> {
        let found = self.g.select(self.lp, selector);
        found
            .into_iter()
            .filter_map(|t| self.g.holder_for(self.lp, t))
            .collect()
    }
    fn named(&mut self, name: &str) -> Holder {
        if name.eq_ignore_ascii_case(self.g.acting_player_name(&*self.lp))
            && self.lp.common.pl.player.is_some()
        {
            return self
                .g
                .holder_for(self.lp, Target::Player)
                .unwrap_or_else(|| Holder::named(name));
        }
        match self.g.target_of_holder(self.lp, name) {
            Some(t) => self
                .g
                .holder_for(self.lp, t)
                .unwrap_or_else(|| Holder::named(name)),
            None => Holder::named(name),
        }
    }
    fn source(&mut self) -> Option<(Holder, bool)> {
        let entity = match &self.g.server.command_source {
            Some(s) => s.entity,
            None => Some(Target::Player),
        }?;
        let name = match entity {
            Target::Player => self.g.acting_player_name(&*self.lp).to_owned(),
            Target::Mob(id) | Target::Item(id) => uuid_text(self.g.uuid_for(self.lp, id)),
            _ => return None,
        };
        let text = feedback_name(self.g.target_name(self.lp, entity), &name);
        Some((
            Holder {
                display: Some(literal(&text.plain())),
                text,
                name,
            },
            entity == Target::Player,
        ))
    }
    fn resolve(&mut self, c: Comp) -> Comp {
        self.g.resolve_component(&mut *self.lp, c)
    }
    fn feedback(&mut self, message: Text) {
        self.g.feedback(&mut *self.lp, message);
    }
}

#[cfg(test)]
pub(in crate::game) mod tab_list_tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicI32, Ordering},
        mpsc,
    };
    use sunrise_protocol::packets::configuration::ClientInformation;
    use sunrise_sim::lan::{Joined, PlayerSender, TestSlab};

    fn guest(slab: &mut TestSlab, uuid: u128, name: &str) -> Guest {
        let (tx, _rx) = mpsc::channel();
        Guest::new(
            slab.alloc(),
            Joined {
                conn: uuid as u32,
                uuid,
                name: name.into(),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(42)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            uuid as i32,
            [0.0, 64.0, 0.0],
            8,
        )
    }

    #[test]
    #[cfg(any())]
    fn lan_tab_list_tracks_join_and_disconnect() {
        let me = TabPlayer::new(1, PLAYER_NAME);
        let mut slab = TestSlab::new();
        let mut guests = vec![guest(&mut slab, 2, "Alex")];
        let players = local_tab_players(me.clone(), &guests, &slab);
        assert_eq!(players.as_slice(), std::slice::from_ref(&me));
        assert!(!tab_list::visible(true, true, true, players.len(), false));

        guests[0].placed = true;
        let players = local_tab_players(me.clone(), &guests, &slab);
        assert_eq!(players.len(), 2);
        assert_eq!(players[0], me);
        assert_eq!(players[1].uuid, 2);
        assert_eq!(players[1].name, "Alex");
        assert!(tab_list::visible(true, true, true, players.len(), false));
        assert!(!tab_list::visible(true, false, true, players.len(), false));

        guests.clear();
        let players = local_tab_players(me, &guests, &slab);
        assert_eq!(players.len(), 1);
        assert!(!tab_list::visible(true, true, true, players.len(), false));
        assert!(tab_list::visible(true, true, true, players.len(), true));
        // F1 (`Hud.isHidden`) takes the list away: `extractRenderState` draws
        // it inside `if (!isHidden)`, the key and the objective aside.
        assert!(!tab_list::visible(false, true, true, players.len(), true));
        assert!(!tab_list::visible(false, true, false, 2, false));
    }

    #[test]
    fn lan_tab_list_reads_current_guest_state() {
        let me = TabPlayer::new(1, PLAYER_NAME);
        let mut slab = TestSlab::new();
        let mut guests = vec![guest(&mut slab, 2, "Alex"), guest(&mut slab, 3, "Grumm")];
        for guest in &mut guests {
            guest.placed = true;
        }
        slab.record_mut(guests[0].player)
            .unwrap()
            .mode_parts()
            .set_mode(sunrise_core::game_mode::GameMode::Spectator);
        let players = local_tab_players(me.clone(), &guests, &slab);
        assert_eq!(players.len(), 3);
        assert_eq!(
            players[1].game_mode,
            sunrise_level::profile_lookup::SPECTATOR
        );
        assert_eq!(players[1].latency, 42);
        assert_eq!(
            players[1].skin,
            sunrise_level::profile_lookup::default_skin(2)
        );
        assert_eq!(players[2].name, "Grumm");

        slab.record_mut(guests[0].player)
            .unwrap()
            .mode_parts()
            .set_mode(sunrise_core::game_mode::GameMode::Creative);
        guests[0].latency.store(123, Ordering::Relaxed);
        guests.remove(1);
        let players = local_tab_players(me, &guests, &slab);
        assert_eq!(players.len(), 2);
        assert_eq!(players[1].game_mode, 1);
        assert_eq!(players[1].latency, 123);
    }
}

#[cfg(test)]
pub(in crate::game) mod team_tests {
    use super::*;
    /// #14279: `ScoreHolder.getFeedbackDisplayName` keeps the display name and
    /// its insertion, and shows the scoreboard name (an entity's UUID) on hover.
    #[test]
    fn a_feedback_name_shows_the_scoreboard_name_on_hover() {
        let uuid = "00000001-0000-0002-0000-000300000004";
        let display = Text::translate("entity.minecraft.pig", &[]).with_component_fields(vec![
            (
                "hover_event".into(),
                serde_json::json!({"action": "show_entity", "id": "minecraft:pig", "uuid": uuid}),
            ),
            ("insertion".into(), uuid.into()),
        ]);
        let c = feedback_name(display, uuid).component();
        assert_eq!(c["translate"], "entity.minecraft.pig");
        assert_eq!(c["insertion"], uuid);
        assert_eq!(
            c["hover_event"],
            serde_json::json!({"action": "show_text", "value": uuid})
        );
    }

    const WOLF: [i32; 4] = [1, 2, 3, 4];
    const CAT: [i32; 4] = [5, 6, 7, 8];
    const STEVE: [i32; 4] = [9, 10, 11, 12];

    /// The player in place is on `red`, the cat on `blue`; nobody else is on a
    /// team (`Game::mob_team` names the player by profile, a mob by UUID).
    fn board() -> Scoreboard {
        let mut board = Scoreboard::default();
        board.add_team("red");
        board.add_to_team("Steve", "red");
        board.add_team("blue");
        board.add_to_team(&uuid_text(CAT), "blue");
        board
    }

    fn team_name(team: Option<&sb::Team>) -> Option<&str> {
        team.map(|t| t.name.as_str())
    }

    #[test]
    fn a_tamed_pet_with_no_team_answers_its_owners() {
        let board = board();
        let wolf = uuid_text(WOLF);
        assert_eq!(
            team_name(pet_team(&board, &wolf, Some("Steve"))),
            Some("red")
        );
    }

    #[test]
    fn a_pet_with_its_own_team_answers_that_one() {
        let board = board();
        let cat = uuid_text(CAT);
        assert_eq!(
            team_name(pet_team(&board, &cat, Some("Steve"))),
            Some("blue")
        );
    }

    #[test]
    fn an_untamed_pet_answers_no_team() {
        let board = board();
        let wolf = uuid_text(WOLF);
        // `mob_team` names no owner for a pet that is not tamed.
        assert_eq!(pet_team(&board, &wolf, None), None);
    }

    #[test]
    fn a_pet_owned_by_a_pet_reaches_the_root_owner() {
        let board = board();
        // The wolf's owner is the cat, whose own owner is the player: the
        // wolf answers the player's team, not the cat's.
        let pet_owner = |pet: [i32; 4]| (pet == CAT).then_some(STEVE);
        let root = root_owner(CAT, pet_owner);
        assert_eq!(root, STEVE);
        let root_name = if root == STEVE { "Steve" } else { "nobody" };
        assert_eq!(
            team_name(pet_team(&board, &uuid_text(WOLF), Some(root_name))),
            Some("red")
        );
        // An owner loop (only `/data` can make one) stops instead of hanging.
        let looped = |uuid: [i32; 4]| Some(if uuid == WOLF { CAT } else { WOLF });
        let root = root_owner(WOLF, looped);
        assert!(root == WOLF || root == CAT);
    }

    #[test]
    fn air_score_follows_the_air_supply_and_updates_only_on_change() {
        let mut rec = Recorded::default();
        let first = rec.changed_scores(20, 120, 0, 0, 0);
        assert!(first.contains(&(sb::CRITERIA_AIR, 120)));
        assert!(rec.changed_scores(20, 120, 0, 0, 0).is_empty());
        assert_eq!(
            rec.changed_scores(20, 119, 0, 0, 0),
            vec![(sb::CRITERIA_AIR, 119)]
        );
        assert_eq!(
            rec.changed_scores(20, -5, 0, 0, 0),
            vec![(sb::CRITERIA_AIR, -5)]
        );
    }

    #[test]
    #[ignore = "daily"]
    fn teams_view_borrows_without_allocating_and_answers_a_team_change_live() {
        use crate::game::native_entity_refs::tests::with_game;
        use crate::game::server_side::ServerAtRef;
        use sunrise_sim::mobs::Who;
        with_game(|game| {
            game.with_turn(|game, lp| {
                assert!(game.common.score.board.teams().is_empty());
                let (team, allocs) = sunrise_threads::allocation_count::measure(|| {
                    let at = ServerAtRef {
                        g: &*game,
                        lp: &*lp,
                    };
                    at.teams_view().of(Who::Player).is_none()
                });
                assert!(team);
                assert_eq!(allocs, 0);
                let player_name = game.acting_player_name(lp).to_owned();
                game.common.score.board.add_team("red");
                game.common.score.board.add_to_team(&player_name, "red");
                let at = ServerAtRef {
                    g: &*game,
                    lp: &*lp,
                };
                assert_eq!(
                    at.teams_view().of(Who::Player).map(|t| t.name.as_str()),
                    Some("red")
                );
            });
        });
    }
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::scoreboard_common::CommonGameExt1 as _;
