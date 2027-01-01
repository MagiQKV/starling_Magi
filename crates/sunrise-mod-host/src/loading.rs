//! Installed native code loading.
use crate::builtins::BuiltInMod;
use mod_api::__private::{game::Fields, native::BuiltMod};
use std::{
    collections::{BTreeSet, HashSet},
    path::Path,
};
#[path = "loading/starling.rs"]
mod starling;
#[allow(unused_imports)]
pub use self::starling::*;
use sunrise_mod_package::{
    Manifest,
    dependencies::{Overrides, Resolution, resolve_manifests},
    manifest::Side,
    mod_list,
};

fn resolve_startup(
    manifests: &[&Manifest],
    side: Side,
    game_dir: &Path,
) -> Result<Resolution, String> {
    // The native dynamic loader and compiled package inventory already enforce
    // native physical requirements. Only logical requirements reach this resolver.
    let overrides = Overrides::read(&game_dir.join(mod_list::DIR))?;
    resolve_manifests(manifests, side, &overrides).map_err(|error| error.to_string())
}

fn runs_on_side(declared: Side, installation: Side) -> bool {
    match declared {
        Side::Both | Side::Server => true,
        Side::Client => installation == Side::Client,
        _ => false,
    }
}

/// Filter statically linked built-ins before `Runtime::load_with_builtins`: any built-in switched off in
/// `sunrise-mods.txt` (`mod.<id>:false`) and not required by any enabled mod, or targeting the
/// other side, is omitted without calling its hook factory, so it allocates nothing and never
/// enters `native.built()`, the join list, `code_ids`, or `level_mods`. Duplicate built-in ids are
/// refused unconditionally.
fn select_active_builtins(
    builtins: &[BuiltInMod],
    enabled_explicit: &BTreeSet<String>,
    disabled: &BTreeSet<String>,
    required_enabled: &BTreeSet<String>,
    installation: Side,
) -> Result<(Vec<mod_api::ModEntry>, Vec<BuiltMod>), String> {
    let mut parsed = Vec::with_capacity(builtins.len());
    let mut seen = HashSet::with_capacity(builtins.len());
    for builtin in builtins {
        let manifest = builtin.parse_manifest()?;
        if !seen.insert(manifest.id.clone()) {
            return Err(format!("duplicate built-in mod id {}", manifest.id));
        }
        parsed.push((builtin, manifest));
    }
    let mut entries = Vec::new();
    let mut metas = Vec::new();
    for (builtin, manifest) in parsed {
        let on_by_choice = if disabled.contains(&manifest.id) {
            false
        } else if manifest.default_enabled {
            true
        } else {
            enabled_explicit.contains(&manifest.id)
        };
        if (!on_by_choice && !required_enabled.contains(&manifest.id))
            || !runs_on_side(manifest.side, installation)
        {
            continue;
        }
        let meta = BuiltInMod::built_mod_from(&manifest);
        let id = meta.id;
        metas.push(meta);
        entries.push(mod_api::ModEntry::new(id, (builtin.hooks)()));
    }
    Ok((entries, metas))
}

/// Resolve which built-in mods are enabled at startup using the shared
/// `sunrise_mod_package::dependencies::resolve_effective_mods` resolver with the same
/// `dependency-overrides.toml` and dependency-row side rules as `resolve_startup`.
///
/// Returns `(effective_enabled, auto_required_builtins)`.
fn resolve_required_builtins(
    exe: Option<&Path>,
    built: &[BuiltMod],
    builtins: &[BuiltInMod],
    game_dir: &Path,
    dev_mods: &[std::path::PathBuf],
    settings: &mod_list::ModList,
    installation: Side,
) -> Result<(BTreeSet<String>, BTreeSet<String>), String> {
    let mut manifests = Vec::new();
    for builtin in builtins {
        manifests.push(builtin.parse_manifest()?);
    }
    if let Some(dir) = exe.and_then(Path::parent) {
        let native_dir = dir.join(mod_list::NATIVE_DIR);
        for id in built.iter().map(|b| b.id) {
            let path = native_dir.join(id).join("sunrise-mod.toml");
            if let Ok(text) = std::fs::read_to_string(&path)
                && let Ok(manifest) = Manifest::parse(&text)
            {
                manifests.push(manifest);
            }
        }
    }
    for content in
        sunrise_mod_package::selection::content_packages(game_dir, &settings.enabled, dev_mods)
    {
        manifests.push(content.package.manifest);
    }
    if manifests.is_empty() {
        return Ok((BTreeSet::new(), BTreeSet::new()));
    }
    let overrides = Overrides::read(&game_dir.join(mod_list::DIR))?;
    let refs: Vec<&Manifest> = manifests.iter().collect();
    let effective = sunrise_mod_package::dependencies::resolve_effective_mods(
        &refs,
        &settings.enabled,
        &settings.disabled,
        installation,
        &overrides,
    )
    .map_err(|e| e.to_string())?;
    let auto_required = effective.required_builtins.into_keys().collect();
    Ok((effective.enabled, auto_required))
}

/// Whether `manifest` enters `level_mods::set_loaded` (`fml.LoadingModList`).
///
/// Built-in client-only mods (such as `sunrise_controllers`) are part of the shipped game build
/// and put nothing into a saved world; omitting them keeps vanilla saves free of an `fml` tag and
/// avoids false Missing Mods prompts when a built-in client mod is toggled off. Third-party mods
/// (including third-party client mods) retain the existing `mod_mismatch` saved-inventory contract.
fn record_in_level_mods(manifest: &Manifest) -> bool {
    !(manifest.builtin && manifest.side == Side::Client)
}

/// Without `sunrise-extras` no opt-in carries over (docs/forking.md).
#[cfg(not(feature = "sunrise-extras"))]
fn carry_legacy_builtin_opt_ins(_: &Path, _: &[BuiltInMod], _: &mut mod_list::ModList) {}
/// Carry over an existing player's explicit opt-in from any built-in mod's
/// `legacy_enabled_from` entries when `sunrise-mods.txt` has no explicit preference
/// for that mod yet, persisting the preference once. Fresh installs and explicit
/// `mod.<id>:false` lines stay off.
#[cfg(feature = "sunrise-extras")]
fn carry_legacy_builtin_opt_ins(
    game_dir: &Path,
    builtins: &[BuiltInMod],
    settings: &mut mod_list::ModList,
) {
    let mut file_cache: std::collections::HashMap<String, Option<String>> =
        std::collections::HashMap::new();
    let mut changed = false;
    for builtin in builtins {
        let Ok(manifest) = Manifest::parse(builtin.manifest_toml) else {
            continue;
        };
        if manifest.legacy_enabled_from.is_empty()
            || settings.enabled.contains(&manifest.id)
            || settings.disabled.contains(&manifest.id)
        {
            continue;
        }
        let opted_in = manifest.legacy_enabled_from.iter().any(|entry| {
            let text = file_cache
                .entry(entry.file.clone())
                .or_insert_with(|| std::fs::read_to_string(game_dir.join(&entry.file)).ok());
            let Some(text) = text.as_deref() else {
                return false;
            };
            text.lines().any(|line| {
                let Some((k, v)) = line.split_once(':') else {
                    return false;
                };
                k.trim() == entry.key && v.trim() == "true"
            })
        });
        if opted_in {
            settings.enabled.insert(manifest.id);
            changed = true;
        }
    }
    if changed && let Err(error) = settings.save(game_dir) {
        log::warn!("Sunrise: could not persist carried-over built-in mod opt-in: {error}");
    }
}

/// Load installed native code, register its dependency-ordered entries,
/// and start the engine. Keep the validated startup lease alive for the whole run.
pub fn main_with(
    mut mods: Vec<mod_api::ModEntry>,
    built: &'static [BuiltMod],
    builtins: &[BuiltInMod],
    startup: sunrise_client::entry::Startup,
) {
    if let Err(error) = install_platform() {
        eprintln!("Sunrise: {error}");
        std::process::exit(1);
    }
    let exe = std::env::current_exe();
    let mut startup_settings = mod_list::ModList::load(&startup.launch().context.game_dir);
    carry_legacy_builtin_opt_ins(
        &startup.launch().context.game_dir,
        builtins,
        &mut startup_settings,
    );
    let (required_enabled, auto_required_builtins) = match resolve_required_builtins(
        exe.as_deref().ok(),
        built,
        builtins,
        &startup.launch().context.game_dir,
        &startup.launch().context.dev_mods,
        &startup_settings,
        startup.launch().installation_side(),
    ) {
        Ok(enabled) => enabled,
        Err(error) => {
            eprintln!("Sunrise: mod load refused: {error}");
            std::process::exit(1);
        }
    };
    mod_api::__private::install_required_builtins(auto_required_builtins);
    let (builtin_entries, builtin_built) = match select_active_builtins(
        builtins,
        &startup_settings.enabled,
        &startup_settings.disabled,
        &required_enabled,
        startup.launch().installation_side(),
    ) {
        Ok(selected) => selected,
        Err(error) => {
            eprintln!("Sunrise: {error}");
            std::process::exit(1);
        }
    };
    mods.extend(builtin_entries);
    let native: Result<_, Box<dyn std::error::Error + Send + Sync>> = exe
        .as_ref()
        .map_err(|e| e.to_string().into())
        .and_then(|exe| {
            sunrise_mod_package::runtime::Runtime::load_with_builtins(exe, built, &builtin_built)
                .map_err(Into::into)
        });
    let native = match native {
        Ok(native) => native,
        Err(error) => {
            eprintln!("Sunrise: {error}");
            std::process::exit(1);
        }
    };
    #[cfg(feature = "client")]
    mod_render::render::install();
    sunrise_client::entry::start(
        native,
        |native, launch| load_code(mods, native, launch),
        startup,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::__private::native::BuiltMod;
    use std::{fs, path::PathBuf};
    use sunrise_mod_package::{dependencies::OVERRIDES, runtime::Runtime};

    #[test]
    fn native_startup_requires_manifest_only_data_unless_dropped() {
        const BUILT: &[BuiltMod] = &[
            BuiltMod {
                id: "addon",
                version: "1.0.0",
                side: Side::Both,
            },
            BuiltMod {
                id: "data",
                version: "1.0.0",
                side: Side::Both,
            },
        ];
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let root = Scratch(std::env::temp_dir().join(format!(
            "sunrise-native-startup-deps-{}",
            std::process::id()
        )));
        let package = root.0.join(mod_list::NATIVE_DIR).join("addon");
        fs::create_dir_all(package.join("src")).unwrap();
        fs::write(
            package.join("Cargo.toml"),
            "[package]\nname='addon'\nversion='1.0.0'\n",
        )
        .unwrap();
        fs::write(package.join("src/lib.rs"), "").unwrap();
        fs::write(package.join("sunrise-mod.toml"), format!(
            "id='addon'\nname='Addon'\nversion='1.0.0'\napi='0.2'\nside='both'\ncapabilities=['registries']\n[dependencies]\ndata='^1'\n[native]\ngame='26.3'\nsunrise='{}'\nmixins='{}'\n",
            "a".repeat(40), "b".repeat(40),
        )).unwrap();
        let executable = root.0.join("sunrise-client");
        let native = Runtime::load_with_builtins(&executable, &BUILT[..1], &[]).unwrap();
        let manifests = [&native.packages()[0].manifest];
        assert_eq!(
            resolve_startup(&manifests, Side::Client, &root.0).unwrap_err(),
            "addon requires missing mod data"
        );

        let mods_dir = root.0.join(mod_list::DIR);
        fs::create_dir(&mods_dir).unwrap();
        fs::write(mods_dir.join(OVERRIDES), "[addon]\ndata='drop'\n").unwrap();
        let resolved = resolve_startup(&manifests, Side::Client, &root.0).unwrap();
        assert_eq!(resolved.order, [0]);
        assert!(!resolved.effective.permits("addon", "data"));

        // If the executable actually includes the dependency's code, its package
        // is required before logical policy can be applied, even with the drop.
        let error = Runtime::load_with_builtins(&executable, BUILT, &[]).unwrap_err();
        assert_eq!(error.refused.len(), 1);
        assert!(error.to_string().contains("data 1.0.0:"), "{error}");
    }

    #[test]
    fn select_active_builtins_omits_disabled_and_wrong_side_without_calling_factory() {
        struct Dummy;
        impl mod_api::Hooks for Dummy {
            fn subscribed(&self) -> &'static [Option<mod_api::HookId>] {
                &[]
            }
        }
        fn active_hooks() -> Box<dyn mod_api::Hooks> {
            Box::new(Dummy)
        }
        fn never_called() -> Box<dyn mod_api::Hooks> {
            panic!("disabled or wrong-side built-in factory must not run")
        }
        let builtins = [
            BuiltInMod {
                manifest_toml: "id='sunrise_on'\nname='On'\nversion='0.1.0'\nside='client'\nbuiltin=true\n",
                hooks: active_hooks,
            },
            BuiltInMod {
                manifest_toml: "id='sunrise_off'\nname='Off'\nversion='0.1.0'\nside='client'\nbuiltin=true\n",
                hooks: never_called,
            },
            BuiltInMod {
                manifest_toml: "id='sunrise_server_only'\nname='Server'\nversion='0.1.0'\nside='server'\nbuiltin=true\n",
                hooks: active_hooks,
            },
            BuiltInMod {
                manifest_toml: "id='distantsunrises'\nname='DS'\nversion='0.1.0'\nside='client'\nbuiltin=true\ndefault_enabled=false\n",
                hooks: never_called,
            },
        ];
        let disabled = BTreeSet::from(["sunrise_off".to_owned()]);
        let empty = BTreeSet::new();
        // On a client build, both client built-ins and server built-ins (for single-player
        // integrated server) are selected; disabled and default-off built-ins stay omitted.
        let (entries, metas) =
            select_active_builtins(&builtins, &empty, &disabled, &empty, Side::Client).unwrap();
        let ids: Vec<_> = entries.iter().map(|e| e.fields().id).collect();
        assert_eq!(ids, ["sunrise_on", "sunrise_server_only"]);
        let meta_ids: Vec<_> = metas.iter().map(|m| m.id).collect();
        assert_eq!(meta_ids, ["sunrise_on", "sunrise_server_only"]);

        // On a dedicated server build, `side = "server"` built-ins load and `side = "client"`
        // built-ins are omitted without calling their hooks factory.
        let server_builtins = [
            BuiltInMod {
                manifest_toml: "id='sunrise_client_only'\nname='Client'\nversion='0.1.0'\nside='client'\nbuiltin=true\n",
                hooks: never_called,
            },
            BuiltInMod {
                manifest_toml: "id='sunrise_server_only'\nname='Server'\nversion='0.1.0'\nside='server'\nbuiltin=true\n",
                hooks: active_hooks,
            },
        ];
        let (srv_entries, srv_metas) =
            select_active_builtins(&server_builtins, &empty, &empty, &empty, Side::Server).unwrap();
        assert_eq!(srv_entries.len(), 1);
        assert_eq!(srv_entries[0].fields().id, "sunrise_server_only");
        assert_eq!(srv_metas.len(), 1);
        assert_eq!(srv_metas[0].id, "sunrise_server_only");

        // Explicit `mod.distantsunrises:true` turns on a `default_enabled = false` built-in.
        let ds_builtin = [BuiltInMod {
            manifest_toml: "id='distantsunrises'\nname='DS'\nversion='0.1.0'\nside='client'\nbuiltin=true\ndefault_enabled=false\n",
            hooks: active_hooks,
        }];
        let explicit = BTreeSet::from(["distantsunrises".to_owned()]);
        let (exp_entries, _) =
            select_active_builtins(&ds_builtin, &explicit, &empty, &empty, Side::Client).unwrap();
        assert_eq!(exp_entries.len(), 1);
        assert_eq!(exp_entries[0].fields().id, "distantsunrises");

        // When a disabled or default-off built-in is required by an enabled dependent, it loads anyway.
        let required_builtin = [BuiltInMod {
            manifest_toml: "id='sunrise_off'\nname='Off'\nversion='0.1.0'\nside='client'\nbuiltin=true\n",
            hooks: active_hooks,
        }];
        let required = BTreeSet::from(["sunrise_off".to_owned()]);
        let (req_entries, req_metas) = select_active_builtins(
            &required_builtin,
            &empty,
            &disabled,
            &required,
            Side::Client,
        )
        .unwrap();
        assert_eq!(req_entries.len(), 1);
        assert_eq!(req_metas[0].id, "sunrise_off");

        // Duplicate built-in ids are refused even if one would be filtered out.
        let dup = [builtins[0], builtins[0]];
        assert!(
            select_active_builtins(&dup, &empty, &disabled, &empty, Side::Client)
                .is_err_and(|err| err.contains("duplicate built-in"))
        );
    }

    #[test]
    fn record_in_level_mods_omits_client_only_builtins() {
        let client_builtin = Manifest::parse(
            "id='sunrise_probe'\nname='Probe'\nversion='0.1.0'\nside='client'\nbuiltin=true\n",
        )
        .unwrap();
        let both_builtin = Manifest::parse(
            "id='sunrise_both'\nname='Both'\nversion='0.1.0'\nside='both'\nbuiltin=true\n",
        )
        .unwrap();
        let third_party_client = Manifest::parse(&format!(
            "id='third_client'\nname='Third Client'\nversion='0.1.0'\nside='client'\n[native]\ngame='26.3'\nsunrise='{}'\n",
            "a".repeat(40)
        ))
        .unwrap();
        let third_party_both = Manifest::parse(&format!(
            "id='third_both'\nname='Third Both'\nversion='0.1.0'\nside='both'\n[native]\ngame='26.3'\nsunrise='{}'\n",
            "a".repeat(40)
        ))
        .unwrap();
        let third_party_server = Manifest::parse(&format!(
            "id='third_server'\nname='Third Server'\nversion='0.1.0'\nside='server'\n[native]\ngame='26.3'\nsunrise='{}'\n",
            "a".repeat(40)
        ))
        .unwrap();
        assert!(!record_in_level_mods(&client_builtin));
        assert!(record_in_level_mods(&third_party_client));
        assert!(record_in_level_mods(&both_builtin));
        assert!(record_in_level_mods(&third_party_both));
        assert!(record_in_level_mods(&third_party_server));
    }

    #[test]
    fn resolve_required_builtins_respects_overrides_and_client_side_filter() {
        use sunrise_mod_package::dependencies::OVERRIDES;

        struct Dummy;
        impl mod_api::Hooks for Dummy {
            fn subscribed(&self) -> &'static [Option<mod_api::HookId>] {
                &[]
            }
        }
        fn dummy_hooks() -> Box<dyn mod_api::Hooks> {
            Box::new(Dummy)
        }

        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let dir = Scratch(std::env::temp_dir().join(format!(
            "sunrise-req-builtins-overrides-{}",
            std::process::id()
        )));
        let _ = fs::remove_dir_all(&dir.0);
        let mods_dir = dir.0.join(mod_list::DIR);
        fs::create_dir_all(&mods_dir).unwrap();
        // Existing install drops `missing_dep`; startup must not fail before `resolve_startup`.
        fs::write(mods_dir.join(OVERRIDES), "[addon]\nmissing_dep='drop'\n").unwrap();
        // Third-party mod on disk requires:
        // - `missing_dep` (overridden to drop)
        // - `srv_only` with `side = "server"` (must be ignored on Side::Client)
        // - `sunrise_lib` (a default-off built-in that must be auto-selected)
        let addon_dir = mods_dir.join("addon");
        fs::create_dir_all(&addon_dir).unwrap();
        let line = sunrise_core::version::VERSION_ID;
        let manifest = format!(
            "game='{line}'\n{}",
            concat!(
                "id='addon'\n",
                "name='Addon'\n",
                "version='1.0.0'\n",
                "side='both'\n",
                "[dependencies]\n",
                "missing_dep = '>=1.0.0'\n",
                "srv_only = { version = '>=1.0.0', side = 'server' }\n",
                "sunrise_lib = '>=0.1.0'\n",
            ),
        );
        fs::write(addon_dir.join("sunrise-mod.toml"), manifest).unwrap();

        let builtins = [BuiltInMod {
            manifest_toml: "id='sunrise_lib'\nname='Lib'\nversion='0.1.0'\nside='client'\nbuiltin=true\ndefault_enabled=false\n",
            hooks: dummy_hooks,
        }];
        let (enabled, auto_required) = resolve_required_builtins(
            None,
            &[],
            &builtins,
            &dir.0,
            &[addon_dir],
            &mod_list::ModList::default(),
            Side::Client,
        )
        .unwrap();
        assert!(enabled.contains("addon"));
        assert!(enabled.contains("sunrise_lib"));
        assert_eq!(auto_required, BTreeSet::from(["sunrise_lib".to_owned()]));
    }

    struct Dummy;
    impl mod_api::Hooks for Dummy {
        fn subscribed(&self) -> &'static [Option<mod_api::HookId>] {
            &[]
        }
    }
    fn empty_hooks() -> Box<dyn mod_api::Hooks> {
        Box::new(Dummy)
    }
    const LEGACY_PROBE: &str = "id='sunrise_probe'\nname='Probe'\nversion='0.1.0'\nside='client'\nbuiltin=true\ndefault_enabled=false\nlegacy_enabled_from=[{file='sunrise-extras.txt',key='flagA'},{file='sunrise-extras.txt',key='flagB'}]\n";

    /// Without `sunrise-extras` no opt-in carries over and `sunrise-mods.txt` is not written.
    #[cfg(not(feature = "sunrise-extras"))]
    #[test]
    fn a_build_without_extras_carries_no_legacy_opt_in() {
        let builtins = [BuiltInMod {
            manifest_toml: LEGACY_PROBE,
            hooks: empty_hooks,
        }];
        let dir = std::env::temp_dir().join(format!(
            "sunrise-legacy-builtin-optin-plain-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("sunrise-extras.txt"), "flagA:true\n").unwrap();
        let mut opted = mod_list::ModList::default();
        carry_legacy_builtin_opt_ins(&dir, &builtins, &mut opted);
        assert!(!opted.enabled.contains("sunrise_probe"));
        assert!(!dir.join(mod_list::FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "sunrise-extras")]
    #[test]
    fn carry_legacy_builtin_opt_ins_respects_fresh_install_explicit_disable_and_persists_once() {
        let builtins = [BuiltInMod {
            manifest_toml: LEGACY_PROBE,
            hooks: empty_hooks,
        }];
        let dir = std::env::temp_dir().join(format!(
            "sunrise-legacy-builtin-optin-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Fresh install: stays off and writes nothing.
        let mut fresh = mod_list::ModList::default();
        carry_legacy_builtin_opt_ins(&dir, &builtins, &mut fresh);
        assert!(!fresh.enabled.contains("sunrise_probe"));
        assert!(!dir.join(mod_list::FILE).exists());

        // Existing player opted into one of the legacy keys: enabled and persisted once.
        std::fs::write(dir.join("sunrise-extras.txt"), "flagA:true\nflagB:false\n").unwrap();
        let mut opted = mod_list::ModList::default();
        carry_legacy_builtin_opt_ins(&dir, &builtins, &mut opted);
        assert!(opted.enabled.contains("sunrise_probe"));
        let saved = std::fs::read_to_string(dir.join(mod_list::FILE)).unwrap();
        assert!(saved.contains("mod.sunrise_probe:true"));

        // Explicit mod.<id>:false overrides legacy opt-in.
        let mut disabled = mod_list::ModList::default();
        disabled.disabled.insert("sunrise_probe".into());
        carry_legacy_builtin_opt_ins(&dir, &builtins, &mut disabled);
        assert!(!disabled.enabled.contains("sunrise_probe"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
