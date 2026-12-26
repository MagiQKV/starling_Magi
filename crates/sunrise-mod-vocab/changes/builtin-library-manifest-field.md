# Built-in library manifest field (`library = true`)

Built-in mods that export a linkable Rust library crate in the SDK now declare `library = true`
alongside `builtin = true` in `sunrise-mod.toml`. Feature built-ins omit `library` and never enter
the SDK.

## Migration

- For a built-in library mod under `extras/libraries/<name>/`, set `builtin = true` and
  `library = true` in `sunrise-mod.toml`.
- For an external mod depending on a built-in library, add the semver entry in `sunrise-mod.toml`
  `[dependencies]` and (for native Rust mods) `<pkg> = { path = ".sunrise/sdk/api/builtin/<pkg>" }`
  in `Cargo.toml`.
