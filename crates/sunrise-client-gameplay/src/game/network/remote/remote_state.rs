use super::Remote;
use std::sync::Arc;
use sunrise_gameplay_common::game::{api_values::TryIntoApi, remote::client_has_level};

impl Remote {
    pub fn set_menu_title(&mut self, title: Option<sunrise_game_data::text::Text>) {
        self.menu_title_snapshot = title.try_into_api().ok().flatten().map(Arc::new);
        self.menu_title = title;
    }

    pub fn menu_title_snapshot(&self) -> Option<&mod_api::Text> {
        self.menu_title_snapshot.as_deref()
    }

    pub fn shared_menu_title_snapshot(&self) -> Option<Arc<mod_api::Text>> {
        self.menu_title_snapshot.clone()
    }

    pub(in crate::game) fn refresh_fire_damage(&mut self) {
        self.fire_damage = sunrise_sim::item_damage::ResolvedDamageType::from_synced(
            &self.registries,
            "minecraft:in_fire",
        );
    }

    pub(in crate::game) fn overworld_clock_time(&self) -> i64 {
        self.clock_time(self.overworld_clock)
    }

    /// The server's synchronized `minecraft:timeline` registry and bound `minecraft:timeline`
    /// tags, decoded for client `Environment` construction.
    pub(in crate::game) fn synced_timelines(&self) -> sunrise_level::environment::TimelineTable {
        let mut timelines = std::collections::BTreeMap::new(); // LOOKUP
        if let Some(entries) = self.registries.registries.get("minecraft:timeline") {
            for (name, data) in entries {
                let Some(tag) = data else {
                    continue;
                };
                let json = sunrise_game_data::scoreboard::tag_to_json(tag);
                match sunrise_world::environment_timeline::Timeline::parse(&json) {
                    Ok(timeline) => {
                        timelines.insert(name.clone(), Arc::new(timeline));
                    }
                    Err(error) => {
                        log::warn!("synced timeline {name}: {error}");
                    }
                }
            }
        }
        let mut tags = std::collections::BTreeMap::new(); // LOOKUP
        if let Some(tag_map) = self.registries.tags.get("minecraft:timeline") {
            for (tag, ids) in tag_map {
                let members = ids
                    .iter()
                    .filter_map(|&id| {
                        self.registries
                            .name("minecraft:timeline", id)
                            .map(str::to_owned)
                    })
                    .collect();
                tags.insert(tag.clone(), members);
            }
        }
        sunrise_level::environment::TimelineTable { timelines, tags }
    }

    /// `Minecraft.level != null`: from `handleLogin` until the next
    /// `handleConfigurationStart` (`clearClientLevel`). Minecraft.tick sends
    /// CLIENT_TICK_END only then, so a client waiting for the server's Login
    /// (a busy server takes seconds to place a new player) sends nothing.
    pub(in crate::game) fn has_level(&self) -> bool {
        client_has_level(self.logged_in, self.reconfiguring)
    }

    /// A player entity's profile name: the one it was created with, else its
    /// player-list entry's (an entity the list named after it spawned).
    pub(in crate::game) fn level_player_name(&self, id: i32, uuid: &u128) -> Option<&str> {
        self.level_player_names
            .get(&id)
            .or_else(|| self.players.get(uuid))
            .map(String::as_str)
    }

    /// The local player's profile UUID.
    pub fn profile(&self) -> u128 {
        self.profile
    }

    /// Another player's profile UUID, by their entity id (None for the local player).
    pub(in crate::game) fn player_uuid(&self, id: u32) -> Option<u128> {
        let uuid = *self.level_players.get(&(id as i32))?;
        (uuid != self.profile).then_some(uuid)
    }
}
