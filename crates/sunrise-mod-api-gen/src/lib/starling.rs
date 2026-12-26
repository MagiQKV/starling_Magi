//! Starling's part of lib.rs: what Starling adds there lives here, so a sync with Sunrise meets
//! only the `mod` line.

use std::path::Path;

/// Each hook of the catalog in `root` with its target (`frame`, `world_tick`, ...), as
/// `sunrise-materialize` writes them into the `native-hooks.json` horizon-mixins reads. The
/// catalog's loader is the library's own: the binary once read `catalog.rs` from its source, which
/// Sunrise's catalog no longer allows (it names the library's other modules).
pub fn hook_targets(root: &Path) -> Result<Vec<(String, String)>, String> {
    Ok(super::Catalog::load(root)?
        .hooks
        .into_iter()
        .map(|hook| (hook.name, hook.target))
        .collect())
}
