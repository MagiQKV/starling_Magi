//! Starling's part of runtime.rs: what Starling adds there lives here, so a sync with Sunrise meets
//! only the `mod` line.
#![allow(clippy::wildcard_imports)]

#[allow(unused_imports)]
use super::*;

impl Runtime {
    /// Starling's Android start: the native libraries' packages beside `native` and the built-in
    /// mods' beside `builtin` (each path's `sunrise-native-mods/<id>/`), as
    /// [`Runtime::load_with_builtins`] reads both beside one executable. A phone has no
    /// executable: the libraries Compile made and the built-ins the APK carries live in folders of
    /// their own.
    pub fn load_split(
        native: &Path,
        built: &[BuiltMod],
        builtin: &Path,
        builtins: &[BuiltMod],
    ) -> Result<Self, RuntimeError> {
        let mut runtime = Self::load_with_builtins(native, built, &[])?;
        if !builtins.is_empty() {
            let own = Self::load_with_builtins(builtin, &[], builtins)?;
            runtime.built.extend(own.built);
            runtime.packages.extend(own.packages);
        }
        Ok(runtime)
    }
}
