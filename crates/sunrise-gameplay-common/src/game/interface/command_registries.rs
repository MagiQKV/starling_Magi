//! The command registries the game keeps in step with what the world's content and data
//! packs define, outside the one-time build in `chat.rs`.
use crate::game::chat_common::TimeMarker;
use crate::game::clocks::{ClockLayout, WorldClocks, same_clock_names};
use std::collections::BTreeMap;

/// Extracts every timeline's `(clock, period)` and every clock's time markers from the world's
/// `minecraft:timeline` table (`ServerClockManager.init`).
pub fn timelines_and_markers(
    table: &sunrise_level::environment::TimelineTable,
) -> (
    BTreeMap<String, (String, Option<i64>)>,
    BTreeMap<(String, String), TimeMarker>,
) {
    let mut timelines = BTreeMap::new(); // LOOKUP
    let mut markers = BTreeMap::new(); // LOOKUP; ORDER-FREE: inserts into sorted maps
    for (id, timeline) in &table.timelines {
        let period = timeline.period.map(i64::from);
        timelines.insert(id.clone(), (timeline.clock.clone(), period));
        for (marker_id, info) in &timeline.time_markers {
            markers.insert(
                (timeline.clock.clone(), marker_id.clone()),
                TimeMarker {
                    ticks: i64::from(info.ticks),
                    period,
                    show: info.show_in_commands,
                },
            );
        }
    }
    (timelines, markers)
}

pub trait CommandRegistriesGameExt1<'__sg>: crate::game::SideGame<'__sg> {
    /// Active `minecraft:timeline` and `minecraft:world_clock` snapshot for `/time` commands
    /// and `wake_time` (`ServerClockManager.init`, `TimeCommand`).
    /// A client without the world's tables (the window of a single-player or multiplayer
    /// session) takes the server's synchronized `minecraft:timeline` and `minecraft:world_clock`
    /// entries.
    fn sync_timeline_registries(&mut self) {
        let synced;
        let table = if let Some(tables) = self.side_world_tables() {
            &tables.timelines
        } else if let Some(remote) = self.side_remote_synced_timelines() {
            synced = remote;
            &synced
        } else {
            synced = Default::default();
            &synced
        };
        let (timelines, markers) = timelines_and_markers(table);
        let on_server = self.side_world_tables().is_some();
        let mut clocks: Vec<String> = if let Some(tables) = self.side_world_tables() {
            tables
                .packed_registries
                .entries()
                .filter(|(registry, _, admitted)| *registry == "minecraft:world_clock" && *admitted)
                .map(|(_, id, _)| id)
                .collect()
        } else {
            self.side_remote_world_clock_ids().unwrap_or_default()
        };
        let remote_default =
            crate::game::side_ops::world::SideOps::side_remote_dimension_context(self.side_state())
                .and_then(|(_, facts)| facts.and_then(|f| f.default_clock.clone()));
        clocks.sort();
        clocks.dedup();
        let common = self.common_mut();
        common.ui.timelines = timelines;
        common.ui.markers = markers;
        let reg = &mut common.ui.registries;
        let timeline_ids: Vec<String> = common.ui.timelines.keys().cloned().collect(); // ORDER-FREE: sorted keys
        reg.timelines.clone_from(&timeline_ids);
        reg.by_registry
            .entry("minecraft:timeline".into())
            .or_default()
            .ids = timeline_ids;
        let mut command_markers: Vec<String> = common
            .ui
            .markers
            .iter()
            .filter(|(_, m)| m.show)
            .map(|((_, marker), _)| marker.clone())
            .collect();
        command_markers.sort();
        command_markers.dedup();
        reg.time_markers = command_markers;
        reg.clocks = clocks;
        reg.by_registry
            .entry("minecraft:world_clock".into())
            .or_default()
            .ids
            .clone_from(&reg.clocks);
        if on_server {
            let layout = common.ui.clocks.layout();
            let uncovered: Vec<&str> = common
                .ui
                .registries
                .clocks
                .iter()
                .map(String::as_str)
                .filter(|name| layout.resolve(name).is_none())
                .collect();
            if !uncovered.is_empty() {
                log::error!("the frozen clock layout lacks registry clocks: {uncovered:?}");
                debug_assert!(
                    false,
                    "the registry clocks are covered by the frozen layout"
                );
            }
        } else {
            let names = common
                .ui
                .registries
                .clocks
                .iter()
                .map(String::as_str)
                .chain(remote_default.as_deref())
                .filter(|name| !name.is_empty())
                .map(Box::<str>::from);
            let layout = ClockLayout::new(names);
            if !same_clock_names(common.ui.clocks.layout(), &layout) {
                common.ui.clocks = WorldClocks::new(layout);
            }
        }
    }

    /// Active enchantment registry snapshot for command codecs and completions.
    /// Replace both ID views and the world's tags; keep the existing registry tags intact.
    fn sync_enchantment_registries(&mut self) {
        let definitions = self.active_enchantment_definitions();
        let ids: Vec<String> = definitions
            .list
            .iter()
            .map(|entry| entry.id.to_string())
            .collect();
        let mut tags: Vec<String> = definitions.tags.keys().cloned().collect(); // ORDER-FREE: sorted below
        tags.sort();
        let registries = &mut self.common_mut().ui.registries;
        registries.set_enchantment_ids(ids);
        registries.enchantment_tags = Some(tags);
    }

    /// `ResourceOrIdArgument`'s loot tables from the active item tables.
    fn sync_loot_table_ids(&mut self) {
        let mut ids: Vec<String> = self.items().loot_table_ids().map(str::to_owned).collect();
        ids.sort();
        if let Some(entry) = self
            .ui
            .registries
            .by_registry
            .get_mut("minecraft:loot_table")
        {
            entry.ids.clone_from(&ids);
        }
        self.ui.registries.loot_tables = ids;
    }

    /// Item and block tags bound into command registries from the active item tables.
    fn sync_pack_tag_ids(&mut self) {
        let tags = |ids: &std::collections::HashMap<String, std::collections::HashSet<String>>| {
            let mut out: Vec<String> = ids
                .keys()
                .map(|k| sunrise_command::args::normalize(k))
                .collect();
            out.sort();
            out
        };
        let item_tags = tags(&self.items().item_tags);
        let block_tags = tags(&self.items().block_tags);
        let reg = &mut self.ui.registries;
        reg.item_tags.clone_from(&item_tags);
        reg.block_tags.clone_from(&block_tags);
        // Only update exported registry entries so a new empty entry does not hide item ids.
        for (registry, tags) in [
            ("minecraft:item", item_tags),
            ("minecraft:block", block_tags),
        ] {
            if let Some(entry) = reg.by_registry.get_mut(registry) {
                entry.tags = tags;
            }
        }
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> CommandRegistriesGameExt1<'__sg> for G {}

use crate::game::side_ops::tables::TablesSideGameExt as _;
use crate::game::tables::GameItems as _;

use crate::game::tables::WorldTablesExt as _;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use sunrise_level::environment::TimelineTable;
    use sunrise_world::environment_timeline::Timeline;

    #[test]
    fn pack_timeline_markers_bind_to_their_clocks_and_appear_in_time_commands() {
        let day = Timeline::parse(&serde_json::json!({
            "clock": "minecraft:overworld",
            "period_ticks": 24000,
            "time_markers": {
                "minecraft:noon": 6000,
                "minecraft:night": {"ticks": 13000, "show_in_commands": true}
            }
        }))
        .unwrap();
        let festival = Timeline::parse(&serde_json::json!({
            "clock": "minecraft:overworld",
            "period_ticks": 24000,
            "time_markers": {
                "demo:festival_start": {"ticks": 3000, "show_in_commands": true}
            }
        }))
        .unwrap();
        let lunar = Timeline::parse(&serde_json::json!({
            "clock": "demo:moon",
            "period_ticks": 12000,
            "time_markers": {
                "demo:eclipse": {"ticks": 6000, "show_in_commands": true}
            }
        }))
        .unwrap();
        let table = TimelineTable {
            timelines: BTreeMap::from([
                ("minecraft:day".into(), Arc::new(day)),
                ("demo:festival".into(), Arc::new(festival)),
                ("demo:lunar".into(), Arc::new(lunar)),
            ]),
            tags: BTreeMap::new(),
        };
        let (timelines, markers) = timelines_and_markers(&table);
        assert_eq!(
            timelines.get("demo:festival"),
            Some(&("minecraft:overworld".to_owned(), Some(24000)))
        );
        assert_eq!(
            timelines.get("demo:lunar"),
            Some(&("demo:moon".to_owned(), Some(12000)))
        );
        assert_eq!(
            markers
                .get(&("minecraft:overworld".into(), "demo:festival_start".into()))
                .map(|m| (m.ticks, m.period, m.show)),
            Some((3000, Some(24000), true))
        );
        assert_eq!(
            markers
                .get(&("demo:moon".into(), "demo:eclipse".into()))
                .map(|m| (m.ticks, m.period, m.show)),
            Some((6000, Some(12000), true))
        );
        let mut command_markers: Vec<String> = markers
            .iter()
            .filter(|(_, m)| m.show)
            .map(|((_, marker), _)| marker.clone())
            .collect();
        command_markers.sort();
        command_markers.dedup();
        assert_eq!(
            command_markers,
            vec!["demo:eclipse", "demo:festival_start", "minecraft:night"]
        );
    }
}
