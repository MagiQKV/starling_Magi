use super::lifecycle::TrackClock;
use crate::fast_hash::FxHashMap;
use crate::store::classes_generated::{KINDS, kind_spec};
use mod_api::EntityTypeKey;
use std::sync::OnceLock;

struct RegisteredTemplates {
    sorted: Vec<(&'static str, &'static str)>,
    kinds: FxHashMap<&'static str, Option<EntityTypeKey>>, // LOOKUP
}

static TEMPLATES: OnceLock<RegisteredTemplates> = OnceLock::new();
static VANILLA_KINDS: OnceLock<FxHashMap<&'static str, EntityTypeKey>> = OnceLock::new(); // LOOKUP

fn vanilla_kind_by_name(kind: &str) -> Option<EntityTypeKey> {
    VANILLA_KINDS
        .get_or_init(|| KINDS.iter().map(|spec| (spec.id, spec.kind)).collect())
        .get(kind)
        .copied()
}

// Registers content-mod entity type templates once per process.
pub fn register_templates(types: impl IntoIterator<Item = (String, String)>) -> bool {
    if TEMPLATES.get().is_some() {
        return false;
    }
    let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    let mut sorted: Vec<_> = types
        .into_iter()
        .map(|(id, template)| (leak(id), leak(template)))
        .collect();
    sorted.sort_unstable();
    let kinds = sorted
        .iter()
        .map(|&(id, base)| (id, vanilla_kind_by_name(base)))
        .collect(); // LOOKUP
    TEMPLATES.set(RegisteredTemplates { sorted, kinds }).is_ok()
}

pub fn templates() -> &'static [(&'static str, &'static str)] {
    TEMPLATES.get().map_or(&[], |t| t.sorted.as_slice())
}

pub fn has_template(kind: &str) -> bool {
    TEMPLATES.get().is_some_and(|t| t.kinds.contains_key(kind))
}

fn template_kind(kind: &str) -> Option<EntityTypeKey> {
    TEMPLATES.get()?.kinds.get(kind).copied().flatten()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct General {
    pub range: i32,
    pub interval: u32,
}

impl From<&mod_api::__private::GeneralEntityTypeDeclaration> for General {
    fn from(declared: &mod_api::__private::GeneralEntityTypeDeclaration) -> Self {
        Self {
            range: declared.tracking_chunks.max(0),
            interval: match declared.update_interval {
                i32::MAX => 0,
                n => u32::try_from(n).unwrap_or(0),
            },
        }
    }
}

/// A vanilla kind's tracking settings; a mod type resolves through its template's.
pub fn settings_for_kind(kind: EntityTypeKey) -> (u8, u32, bool) {
    let spec = kind_spec(kind).or_else(|| {
        mod_api::__private::entity_type_name(kind)
            .and_then(template_kind)
            .and_then(kind_spec)
    });
    spec.map_or((5, 3, true), |spec| {
        (
            spec.traits.tracking_range,
            spec.traits.update_interval,
            spec.traits.sends_velocity_updates,
        )
    })
}

pub fn clock_for_kind(kind: EntityTypeKey) -> TrackClock {
    let (tracking_range, update_interval, track_deltas) = settings_for_kind(kind);
    TrackClock {
        tick_count: 0,
        update_interval,
        tracking_range,
        track_deltas,
    }
}

pub fn kind_by_name(kind: &str) -> Option<EntityTypeKey> {
    vanilla_kind_by_name(kind).or_else(|| template_kind(kind))
}

pub fn settings_by_name(kind: &str) -> (u8, u32, bool) {
    kind_by_name(kind).map_or((5, 3, true), settings_for_kind)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::__private::entity_types as vt;

    /// Entity-type registries are set once per process, so the body runs in a fresh child process.
    #[test]
    #[ignore = "daily"]
    fn a_mod_type_tracks_with_its_templates_settings() {
        if !crate::fresh_process::in_fresh_test_process(
            "lan::track::settings::tests::a_mod_type_tracks_with_its_templates_settings",
        ) {
            return;
        }
        mod_api::__private::resolve_entity_types(
            vt::VANILLA_NAMES
                .iter()
                .copied()
                .chain(["ruby:hound", "ruby:bolt", "ruby:orphan"]),
            |_| None,
        )
        .unwrap();
        assert!(register_templates([
            ("ruby:bolt".into(), "minecraft:snowball".into()),
            ("ruby:hound".into(), "minecraft:villager".into()),
        ]));
        let key = |id| mod_api::__private::resolved_entity_type_key(id).unwrap();
        assert_eq!(settings_for_kind(vt::VILLAGER), (10, 3, true));
        assert_eq!(settings_for_kind(key("ruby:hound")), (10, 3, true));
        assert_eq!(
            settings_for_kind(key("ruby:bolt")),
            settings_for_kind(vt::SNOWBALL)
        );
        assert_eq!(clock_for_kind(key("ruby:hound")).tracking_range, 10);
        // A registered type with no template keeps the default settings.
        assert_eq!(settings_for_kind(key("ruby:orphan")), (5, 3, true));
    }
}
