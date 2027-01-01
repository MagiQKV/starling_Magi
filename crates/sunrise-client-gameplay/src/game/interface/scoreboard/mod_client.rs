use super::chat_common::PLAYER_NAME;
use sunrise_client::actions::Action;
use sunrise_client::{hud::HudBatch, hud_layout, hud_overlays};
use sunrise_game_data::scoreboard::{self as sb};
use sunrise_gameplay_common::game::CommonLevel;
use sunrise_gameplay_common::game::scoreboard_common::{pet_team, root_owner, tame_owner};
use sunrise_sim::mobs::Who;
use sunrise_sim::mobs::teams::{ActorTeams, TeamHolder, TeamsView};
use sunrise_sim::{lan::playerdata::ints_uuid, save::uuid_text};

/// The client's live actor facts for `TeamsView`, borrowed by the caller for the view's lifetime.
#[derive(Clone, Copy)]
pub(in crate::game) struct ClientActors<'s> {
    client: &'s crate::game::client_side::ClientState,
    lv: &'s CommonLevel,
}

impl<'s> ClientActors<'s> {
    pub(in crate::game) fn new(
        client: &'s crate::game::client_side::ClientState,
        lv: &'s CommonLevel,
    ) -> Self {
        Self { client, lv }
    }
}

impl ActorTeams for ClientActors<'_> {
    fn acting_player_name(&self) -> &str {
        self.client
            .remote
            .as_ref()
            .map_or("", |r| r.profile_name.as_str())
    }
    fn player_name(&self, id: u32) -> Option<&str> {
        let r = self.client.remote.as_ref()?;
        let id = id as i32;
        if id == r.entity_id {
            return Some(r.profile_name.as_str());
        }
        r.level_player_names.get(&id).map(String::as_str)
    }
    fn entity_uuid(&self, id: u32) -> Option<[i32; 4]> {
        self.client
            .replicas
            .key_by_wire_i32(id as i32)
            .and_then(|key| self.client.replica_store.base(key))
            .map(|base| base.uuid)
            .filter(|uuid| *uuid != [0; 4])
            .or_else(|| {
                self.client
                    .remote
                    .as_ref()
                    .and_then(|r| r.level_entity_uuids.get(&(id as i32)))
                    .copied()
                    .map(sunrise_sim::lan::playerdata::uuid_ints)
            })
    }
    fn tame_owner(&self, id: u32) -> Option<[i32; 4]> {
        let key = self.client.replicas.key_by_wire_i32(id as i32)?;
        tame_owner(self.lv.bodies.mobs.get(key)?)
    }
    fn holder_by_uuid(&self, uuid: [i32; 4]) -> Option<TeamHolder<'_>> {
        let bits = ints_uuid(uuid);
        if let Some(r) = self.client.remote.as_ref() {
            if r.profile == bits {
                return Some(TeamHolder::Player(r.profile_name.as_str()));
            }
            if let Some((id, _)) = r.level_players.iter().find(|(_, u)| **u == bits)
                && let Some(name) = r.level_player_names.get(id)
            {
                return Some(TeamHolder::Player(name.as_str()));
            }
        }
        let (wire, _, _) = self.client.replicas.iter_wire().find(|(_, key, _)| {
            self.client
                .replica_store
                .base(*key)
                .is_some_and(|base| base.uuid == uuid)
        })?;
        Some(TeamHolder::Entity(wire.get()))
    }
}

pub(in crate::game) fn tab_players_needed(shown: bool, changed: bool) -> bool {
    shown || changed
}

impl crate::game::ClientGame<'_> {
    /// `Hud.extractScoreboardSidebar` / `displayScoreboardSidebar`.
    #[sunrise_mod_api_macros::replaceable]
    pub(in crate::game) fn draw_scoreboard(&self, batch: &mut HudBatch) {
        let board = &self.common.score.board;
        let Some(objective) = self.sidebar_objective() else {
            return;
        };
        let draws = hud_overlays::sidebar(
            batch.width as i32,
            batch.height as i32,
            board,
            objective,
            &self.client.gui.atlas.font,
            self.client.settings.text_background(0.3),
            self.client.settings.text_background(0.4),
        );
        hud_layout::paint(batch, &self.client.gui.atlas, &draws);
    }
    /// `Hud.extractTabList`: the player list while the player-list key is
    /// held. A local world shows it with a joined LAN guest or a `list`
    /// objective.
    pub(in crate::game::client_side) fn draw_tab_list(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
    ) {
        use sunrise_client::tab_list::{self, TabInputs};
        // Player heads and the player list both draw from the same skin
        // slots: a new frame, with what the last one drew.
        self.flush_skin_slots();
        let key =
            self.client.screen == super::Screen::Playing && self.held_mapping(Action::Playerlist);
        let Some(count) = self.client.remote.as_ref().map(|r| r.listed_player_count()) else {
            self.client.tab_list.0.set_visible(false);
            return;
        };
        let has_objective = self
            .common
            .score
            .board
            .display_objective(sb::SLOT_LIST)
            .is_some();
        let shown = tab_list::visible(
            // `Hud.extractRenderState` draws the list inside `if (!isHidden)`.
            !self.client.chat_ui.hide_gui,
            key,
            self.has_singleplayer_server(),
            count,
            has_objective,
        );
        let changed = self.client.tab_list.0.set_visible(shown);
        if !tab_players_needed(shown, changed) {
            // World skins still need download polling and atlas residency checks.
            self.update_remote_skins(lp);
            self.publish_tab_object_skins();
            return;
        }
        let Some((mut players, online_mode, upside_down)) = self.remote_tab_players(lp) else {
            return;
        };
        if changed {
            // PlayerTabOverlay.setVisible: the names, said as the list comes up.
            self.say_system_now(&tab_list::narration(&players, &self.common.score.board));
        }
        if !shown {
            return;
        }
        // The faces of the players the list shows.
        let faces: sunrise_core::fast_hash::FxHashSet<u128> = // LOOKUP
            tab_list::sorted_players(&players, &self.common.score.board)
                .map(|player| player.uuid)
                .collect();
        // ORDER-FREE: membership only, players keep their order
        for p in players.iter_mut().filter(|p| faces.contains(&p.uuid)) {
            p.skin = self.face_skin(p.uuid, &p.skin);
        }
        let board = &self.common.score.board;
        let objective = board.display_objective(sb::SLOT_LIST);
        let up = |id: u128| upside_down.contains(&id);
        let inputs = TabInputs {
            players: &players,
            board,
            objective,
            screen_width: batch.width as i32,
            online_mode,
            gui_ticks: self.visual_ticks(lp) as i64,
            // Sunrise has no "chat background only" option: vanilla's default (on).
            background: tab_list::row_background(
                true,
                self.client.settings.text_background_opacity,
            ),
            upside_down: &up,
        };
        let draws = self
            .client
            .tab_list
            .0
            .layout(&inputs, &self.client.gui.atlas.font);
        sunrise_client::hud_layout::paint(batch, &self.client.gui.atlas, &draws);
    }
    /// Advance the skin slots to a new frame with what the last one drew, and
    /// store any finished skin downloads into the atlas.
    pub(in crate::game::client_side) fn flush_skin_slots(&mut self) {
        let (ready, drawn) = {
            let mut downloads = self.client.skin_downloads.0.borrow_mut();
            (downloads.take_ready(), downloads.take_drawn())
        };
        self.client.skin_slots.next_frame(drawn);
        for (location, rgba) in ready {
            self.store_skin(location, rgba);
        }
    }
    /// The objective in the player's team's sidebar slot, else the sidebar's.
    pub(in crate::game) fn sidebar_objective(&self) -> Option<&sb::Objective> {
        let board = &self.common.score.board;
        if board.display.is_empty() {
            return None;
        }
        // A server's client is in its team by its profile name.
        let name = self
            .client
            .remote
            .as_ref()
            .map_or(PLAYER_NAME, |r| r.profile_name.as_str());
        let team_slot = board
            .players_team(name)
            .and_then(|t| t.color.as_ref())
            .map(|c| format!("sidebar.team.{c}"))
            .and_then(|slot| board.display_objective(&slot));
        team_slot.or_else(|| board.display_objective(sb::SLOT_SIDEBAR))
    }
    /// The sidebar the HUD shows: its objective and its lines, for `status`.
    pub(in crate::game::client_side) fn sidebar_status(&self) -> serde_json::Value {
        let board = &self.common.score.board;
        let Some(objective) = self.sidebar_objective() else {
            return serde_json::Value::Null;
        };
        let scores: serde_json::Map<String, serde_json::Value> = board
            .scores
            .iter()
            .filter_map(|(holder, s)| Some((holder.clone(), s.get(&objective.name)?.value.into())))
            .collect();
        serde_json::json!({ "objective": objective.name, "title": objective.display_text().plain(), "scores": scores })
    }
    /// Client-side viewer team from `Remote::profile_name` (never falls back to server `PLAYER_NAME`).
    pub(in crate::game) fn client_player_team(&self) -> Option<&sb::Team> {
        self.own_team()
    }
    /// Client-side `TamableAnimal.getTeam` of an entity id (other players by profile name, mobs by UUID).
    pub(in crate::game) fn client_mob_team(
        &self,
        lp: &crate::game::ClientTurn,
        id: u32,
    ) -> Option<&sb::Team> {
        if self.common.score.board.teams.is_empty() {
            return None;
        }
        self.client_team_with_owner(lp, id, || {
            self.client
                .replicas
                .key_by_wire_i32(id as i32)
                .and_then(|key| lp.common.lv.bodies.mobs.get(key))
                .and_then(tame_owner)
        })
    }
    /// Client-side `Entity.getTeam` of a mob by wire id, answered through the caller's `actors`.
    pub(in crate::game) fn client_mob_team_of<'t>(
        &'t self,
        actors: &'t dyn ActorTeams,
        wire: u32,
    ) -> Option<&'t sb::Team> {
        TeamsView::new(&self.common.score.board, actors).of(Who::Mob(wire))
    }
    /// Runs `f` with a mob's client team, resolved through a frame-local `ClientActors`.
    pub(in crate::game) fn with_client_mob_team<R>(
        &self,
        lp: &crate::game::ClientTurn,
        wire: u32,
        f: impl FnOnce(Option<&sb::Team>) -> R,
    ) -> R {
        let actors = ClientActors::new(&self.client, &lp.common.lv);
        f(self.client_mob_team_of(&actors, wire))
    }
    /// Client-side team view for `MobWorld`, answered through the caller's `actors`.
    pub(in crate::game) fn client_mob_teams<'s>(
        &'s self,
        actors: &'s dyn ActorTeams,
    ) -> TeamsView<'s> {
        TeamsView::new(&self.common.score.board, actors)
    }
    fn client_team_with_owner(
        &self,
        lp: &crate::game::ClientTurn,
        id: u32,
        owner: impl FnOnce() -> Option<[i32; 4]>,
    ) -> Option<&sb::Team> {
        if let Some(name) = self.remote_player_name(id) {
            return self.common.score.board.players_team(name);
        }
        let uuid = self.client_entity_uuid(id)?;
        let own = uuid_text(uuid);
        if let Some(team) = self.common.score.board.players_team(&own) {
            return Some(team);
        }
        let owner = owner().and_then(|o| self.client_root_owner_name(lp, o));
        pet_team(&self.common.score.board, &own, owner.as_deref())
    }
    fn client_root_owner_name(
        &self,
        lp: &crate::game::ClientTurn,
        owner: [i32; 4],
    ) -> Option<String> {
        let pet_owner = |uuid: [i32; 4]| {
            let pet = self
                .client
                .remote
                .as_ref()
                .and_then(|r| r.level_uuids.get(&ints_uuid(uuid)).copied())
                .and_then(|id| u32::try_from(id).ok())?;
            let m = self
                .client
                .replicas
                .key_by_wire_i32(pet as i32)
                .and_then(|key| lp.common.lv.bodies.mobs.get(key))?;
            if m.extra.tame { m.extra.owner } else { None }
        };
        let root = root_owner(owner, pet_owner);
        let root_u128 = ints_uuid(root);
        if let Some(r) = self.client.remote.as_ref() {
            if r.profile == root_u128 {
                return Some(r.profile_name.clone());
            }
            if let Some((&id, _)) = r.level_players.iter().find(|(_, u)| **u == root_u128) {
                return Some(
                    r.level_player_name(id, &root_u128)
                        .map_or_else(|| uuid_text(root), str::to_owned),
                );
            }
            if r.level_uuids.contains_key(&root_u128) {
                return Some(uuid_text(root));
            }
        }
        None
    }
}

use sunrise_gameplay_common::game::integrated_common::IntegratedCommonGameExt1 as _;
