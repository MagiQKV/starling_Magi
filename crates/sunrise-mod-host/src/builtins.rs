//! Statically linked built-in mods passed into startup by the official layer.
//!
//! Built-ins are ordinary typed-API mods (`mod_api::Hooks`) whose package folders live beside
//! the game executable under `sunrise-native-mods/<id>/` with `builtin = true` in
//! `sunrise-mod.toml`. A built-in that is disabled in `sunrise-mods.txt` (`mod.<id>:false`) or
//! does not run on the current installation side is dropped before `Runtime::load_with_builtins` without ever
//! calling its [`BuiltInMod::hooks`] factory.
use mod_api::{__private::native::BuiltMod, Hooks};
use sunrise_mod_package::Manifest;

/// One statically linked built-in mod supplied to `sunrise_mod_host::main_with`.
///
/// `sunrise-mod.toml` (`manifest_toml`) is the single source of truth for `id`, `version`,
/// `side`, `default_enabled`, and `dependencies` — matching what `xtask stage-builtins` reads.
#[derive(Clone, Copy)]
pub struct BuiltInMod {
    /// Embedded `sunrise-mod.toml` text (`include_str!("../sunrise-mod.toml")`).
    pub manifest_toml: &'static str,
    /// Deferred factory: never called when the built-in is switched off or on the other side.
    pub hooks: fn() -> Box<dyn Hooks>,
}

impl BuiltInMod {
    /// Parse and validate `manifest_toml`, requiring `builtin = true`.
    pub fn parse_manifest(&self) -> Result<Manifest, String> {
        let manifest = Manifest::parse(self.manifest_toml)?;
        if !manifest.builtin {
            return Err(format!(
                "built-in mod {:?} must declare builtin = true in sunrise-mod.toml",
                manifest.id
            ));
        }
        Ok(manifest)
    }

    /// Build the static [`BuiltMod`] identity checked against `sunrise-native-mods/<id>/sunrise-mod.toml`.
    pub(crate) fn built_mod_from(manifest: &Manifest) -> BuiltMod {
        let id: &'static str = Box::leak(manifest.id.clone().into_boxed_str());
        let version: &'static str = Box::leak(manifest.version.to_string().into_boxed_str());
        BuiltMod {
            id,
            version,
            side: manifest.side,
        }
    }
}
