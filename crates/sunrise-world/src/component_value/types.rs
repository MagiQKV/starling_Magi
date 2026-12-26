//! Pinned component registry shared by the saved and stream codecs.

use super::component::NAMES;

/// Built-in registry enumeration excludes process-installed native components.
pub const BUILTIN_COMPONENT_COUNT: usize = NAMES.len();
pub fn builtin_component_name(kind: i32) -> Option<&'static str> {
    usize::try_from(kind)
        .ok()
        .and_then(|kind| NAMES.get(kind))
        .copied()
}
pub fn builtin_component_id(name: &str) -> Option<i32> {
    NAMES
        .iter()
        .position(|candidate| *candidate == name)
        .map(|id| id as i32)
}
