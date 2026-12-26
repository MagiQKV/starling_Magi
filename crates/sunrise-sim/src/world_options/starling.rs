//! Starling's part of world_options.rs, out of Sunrise's file (tools/starling/move_out.py): what
//! Starling adds there lives here, so a sync with Sunrise meets only the `mod` line.
//!
//! `WorldOptions` is kept as JSON across the restart that creates a world with other content mods
//! (world_content.rs `request_create`).
#![allow(clippy::wildcard_imports)]

#[allow(unused_imports)]
use super::*;

pub(super) fn normal_world() -> crate::save::WorldPreset {
    crate::save::WorldPreset::Normal
}

/// `WorldOptions::world_type` as its registry id, for the options Starling keeps across a restart.
pub(super) mod world_type_id {
    use crate::save::WorldPreset;

    pub fn serialize<S: serde::Serializer>(preset: &WorldPreset, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(preset.id())
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<WorldPreset, D::Error> {
        let id: String = serde::Deserialize::deserialize(d)?;
        Ok(WorldPreset::of_id(&id).unwrap_or(WorldPreset::Normal))
    }
}

/// The rules by name as their text, set back through [`GameRules::set_string`].
///
/// [`GameRules::set_string`]: crate::gamerules::GameRules::set_string
pub(super) mod rules_text {
    use crate::gamerules::GameRules;
    use std::collections::BTreeMap;

    pub fn serialize<S: serde::Serializer>(rules: &GameRules, s: S) -> Result<S::Ok, S::Error> {
        let text: BTreeMap<String, String> = rules
            .by_name()
            .into_keys()
            .filter_map(|name| {
                let value = rules.get(&name)?.to_string();
                Some((name, value))
            })
            .collect();
        serde::Serialize::serialize(&text, s)
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<GameRules, D::Error> {
        let text: BTreeMap<String, String> = serde::Deserialize::deserialize(d)?;
        let mut rules = GameRules::default();
        // A name this game doesn't know is left out (set_string says so).
        for (name, value) in &text {
            rules.set_string(name, value);
        }
        Ok(rules)
    }
}
