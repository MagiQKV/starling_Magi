//! The launcher's generated executable for trait mods.
use super::{Bundle, internals};
use std::fs;
use std::path::Path;
use sunrise_mod_package::native_route::{API_PACKAGE, INTERNALS_PACKAGE, PACKAGES};

pub fn read(path: &Path) -> Result<toml::Table, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    text.parse().map_err(|e| format!("{}: {e}", path.display()))
}

fn write(path: &Path, value: &toml::Table) -> Result<(), String> {
    let text = toml::to_string(value).map_err(|e| format!("{}: {e}", path.display()))?;
    fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

fn path_dep(path: &str) -> toml::Table {
    toml::Table::from_iter([("path".into(), path.into())])
}

pub fn template(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).ok()
        .filter(|template| ["/* MOD_ENTRIES */", "/* BUILT_MODS */"].iter()
            .all(|marker| template.matches(marker).count() == 1))
        .ok_or_else(|| crate::host::tr("This game source has no native inventory entry template. Update Sunrise and rebuild the mods against this game.").to_string())
}

pub fn main_rs(template: &str, mods: &[&sunrise_mod_package::Manifest]) -> String {
    // Own the bytes even when the staged SDK template references a static in a dylib.
    let template = template.replace(
        "std::hint::black_box(&sunrise_mod_package::holder::CAPABILITY);",
        "#[used] static HOLDER_CAPABILITY: [u8; sunrise_mod_package::holder::CAPABILITY.len()] = sunrise_mod_package::holder::CAPABILITY; std::hint::black_box(&HOLDER_CAPABILITY);",
    );
    let entries = mods
        .iter()
        .enumerate()
        .map(|(i, m)| format!("        {:?} => mod_{i}::hooks,\n", m.id))
        .collect::<String>();
    let inventory = mods.iter().map(|m| format!(
        "    mod_api::__private::native::BuiltMod {{ id: {:?}, version: {:?}, side: mod_api::Side::{:?} }},\n",
        m.id, m.version.to_string(), m.side,
    )).collect::<String>();
    let markers = [
        ("/* MOD_ENTRIES */", &entries),
        ("/* BUILT_MODS */", &inventory),
    ];
    template
        .split_inclusive("*/")
        .map(|chunk| {
            markers
                .iter()
                .find_map(|(marker, value)| {
                    chunk
                        .strip_suffix(*marker)
                        .map(|prefix| prefix.trim_end_matches([' ', '\t']).to_owned() + value)
                })
                .unwrap_or_else(|| chunk.to_owned())
        })
        .collect::<String>()
}

/// The incoming root Cargo manifest and its validated dependency declarations, reused for staging.
pub struct Project<'a> {
    pub bundle: &'a Bundle,
    pub cargo: toml::Table,
    pub package: String,
    pub(crate) dependencies: Vec<CargoDependency>,
}

/// Where a mod's `Cargo.toml` names the SDK package `package`: the copy of its pinned build that
/// `cargo sunrise-mod` fetches into the project (`.sunrise/sdk/`).
pub fn sdk_path(package: &str) -> String {
    format!(".sunrise/sdk/api/crates/{package}")
}

/// Whether `value`, a mod's dependency `key` on the SDK package `package`, names the SDK the one
/// way the launcher takes: by the path to the mod tool's copy of the pinned SDK ([`sdk_path`]).
/// The launcher builds against its own copy of the same build. Every other form is refused under
/// one code, each with its own reason: the git form the path form replaced, a version alone (which
/// Cargo would resolve from crates.io), any other source selector, and a path elsewhere.
pub fn sdk_source(key: &str, package: &str, value: &toml::Value) -> Result<(), String> {
    let path = sdk_path(package);
    let why = if value.get("git").is_some() {
        "the SDK is no longer named by git".to_owned()
    } else if let Some(selector) = [
        "registry",
        "registry-index",
        "branch",
        "tag",
        "rev",
        "workspace",
    ]
    .into_iter()
    .find(|selector| value.get(*selector).is_some())
    {
        format!("{selector} does not name the SDK")
    } else {
        match value.get("path") {
            None => format!(
                "a version names no source, so Cargo would take {package} from crates.io, where anyone can publish that name"
            ),
            Some(written) if written.as_str() != Some(path.as_str()) => {
                format!("the path must be \"{path}\", the pinned SDK the mod tool fetches")
            }
            Some(_) => return Ok(()),
        }
    };
    Err(format!(
        "E_SDK_SOURCE: {key}: {why}; write {key} = {{ path = \"{path}\" }}, then any cargo sunrise-mod command fetches the pinned SDK there"
    ))
}

pub(crate) enum CargoSource {
    Sdk {
        package: &'static str,
        library: &'static str,
    },
    BuiltinLibrary {
        package: String,
        library: String,
    },
    Local {
        package: String,
        path: String,
    },
    Registry {
        package: String,
        version: Option<String>,
    },
}

/// A source-checked dependency and the table it came from.
pub(crate) struct CargoDependency {
    target: Option<String>,
    kind: &'static str,
    pub key: String,
    pub source: CargoSource,
}

impl CargoDependency {
    pub(crate) fn table_mut<'a>(&self, cargo: &'a mut toml::Table) -> &'a mut toml::Table {
        match &self.target {
            Some(target) => cargo["target"][target.as_str()][self.kind].as_table_mut(),
            None => cargo[self.kind].as_table_mut(),
        }
        .expect("parsed dependencies")
    }
}

#[derive(Debug)]
#[non_exhaustive]
pub enum ProjectError {
    Cargo { mod_id: String, reason: String },
    PackageName { mod_id: String },
    ApiDependency { mod_id: String },
    GameDependency { mod_id: String, key: String },
}

impl std::fmt::Display for ProjectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use crate::host::trf;
        let message = match self {
            Self::Cargo { mod_id, reason } => {
                trf("{mod}: {error}", &[("mod", mod_id), ("error", reason)])
            }
            Self::PackageName { mod_id } => {
                trf("{mod}: Cargo.toml has no package name.", &[("mod", mod_id)])
            }
            Self::ApiDependency { mod_id } => trf(
                "{mod}: Cargo.toml has no sunrise-mod-api dependency.",
                &[("mod", mod_id)],
            ),
            Self::GameDependency { mod_id, key } => trf(
                "E_GAME_DEPENDENCY: {mod}: Cargo.toml depends on the game ({key}). Declare game internals through sunrise-internals instead.",
                &[("mod", mod_id), ("key", key)],
            ),
        };
        f.write_str(&message)
    }
}
impl std::error::Error for ProjectError {}

impl<'a> Project<'a> {
    /// The mod's crate name: its `[lib] name`, or its package name with `_` for `-`.
    pub fn crate_name(&self) -> String {
        self.cargo
            .get("lib")
            .and_then(|l| l.get("name"))
            .and_then(toml::Value::as_str)
            .map_or_else(|| self.package.replace('-', "_"), str::to_owned)
    }

    pub fn read(bundle: &'a Bundle) -> Result<Self, ProjectError> {
        let path = bundle.dir.join("Cargo.toml");
        let cargo_error = |reason| ProjectError::Cargo {
            mod_id: bundle.manifest.id.clone(),
            reason: format!("{}: {reason}", path.display()),
        };
        let metadata = fs::symlink_metadata(&path).map_err(|e| cargo_error(e.to_string()))?;
        if super::crates::is_link_or_junction(&metadata) || !metadata.is_file() {
            return Err(cargo_error(
                "dependency manifest must be an ordinary file".to_owned(),
            ));
        }
        let text = fs::read_to_string(&path).map_err(|e| cargo_error(e.to_string()))?;
        Self::parse(bundle, &text)
    }

    /// Parses the staged Cargo manifest, or one read by a caller with its own input bounds.
    pub fn parse(bundle: &'a Bundle, text: &str) -> Result<Self, ProjectError> {
        let mod_id = || bundle.manifest.id.clone();
        let cargo: toml::Table = text.parse().map_err(|e| ProjectError::Cargo {
            mod_id: mod_id(),
            reason: format!("{}: {e}", bundle.dir.join("Cargo.toml").display()),
        })?;
        check_source_overrides(&cargo).map_err(|reason| ProjectError::Cargo {
            mod_id: mod_id(),
            reason,
        })?;
        let package = cargo
            .get("package")
            .and_then(|p| p.get("name"))
            .and_then(toml::Value::as_str)
            .ok_or_else(|| ProjectError::PackageName { mod_id: mod_id() })?
            .to_owned();
        let dependencies = parse_dependencies(&bundle.manifest.id, &cargo)?;
        let project = Self {
            bundle,
            cargo,
            package,
            dependencies,
        };
        if !project
            .sdk_dependencies()
            .any(|(dep, package, _)| dep.target.is_none() && package == API_PACKAGE)
        {
            return Err(ProjectError::ApiDependency { mod_id: mod_id() });
        }
        Ok(project)
    }

    fn sdk_dependencies(
        &self,
    ) -> impl Iterator<Item = (&CargoDependency, &'static str, &'static str)> {
        self.dependencies.iter().filter_map(|dep| match dep.source {
            CargoSource::Sdk { package, library } if dep.kind == "dependencies" => {
                Some((dep, package, library))
            }
            _ => None,
        })
    }

    fn builtin_library_entries(&self) -> impl Iterator<Item = (&CargoDependency, &str, &str)> {
        self.dependencies
            .iter()
            .filter_map(|dep| match &dep.source {
                CargoSource::BuiltinLibrary { package, library } if dep.kind == "dependencies" => {
                    Some((dep, package.as_str(), library.as_str()))
                }
                _ => None,
            })
    }

    /// The built-in library crates this mod links from the SDK: `(alias_crate_name, library_crate_name)`.
    pub fn builtin_library_dependencies(&self) -> std::collections::BTreeSet<(String, String)> {
        self.builtin_library_entries()
            .map(|(dep, package, library)| {
                let name = if dep.key == package {
                    library.to_owned()
                } else {
                    dep.key.replace('-', "_")
                };
                (name, library.to_owned())
            })
            .collect()
    }

    /// Whether the mod links its game internals facade, under any dependency alias.
    pub fn uses_internals(&self) -> bool {
        self.sdk_dependencies()
            .any(|(_, package, _)| package == INTERNALS_PACKAGE)
    }

    /// The names the mod's code calls the game's packages by (`mod_api` or a
    /// renamed dependency's key), each with its package's library name.
    pub fn api_dependencies(&self) -> std::collections::BTreeSet<(String, &'static str)> {
        self.sdk_dependencies()
            .map(|(dep, package, library)| {
                let name = if dep.key == package {
                    library.to_owned()
                } else {
                    dep.key.replace('-', "_")
                };
                (name, library)
            })
            .collect()
    }
}

pub(crate) fn check_source_overrides(cargo: &toml::Table) -> Result<(), String> {
    for section in ["patch", "replace"] {
        if cargo.contains_key(section) {
            return Err(format!("[{section}] is not allowed in a native mod"));
        }
    }
    Ok(())
}

pub(crate) fn parse_dependencies(
    mod_id: &str,
    cargo: &toml::Table,
) -> Result<Vec<CargoDependency>, ProjectError> {
    let cargo_error = |reason| ProjectError::Cargo {
        mod_id: mod_id.into(),
        reason,
    };
    let targets = cargo
        .get("target")
        .map(|targets| {
            targets
                .as_table()
                .ok_or_else(|| cargo_error("[target] must be a table".into()))
        })
        .transpose()?;
    let configs = std::iter::once((None, Ok(cargo))).chain(targets.into_iter().flatten().map(
        |(target, config)| {
            let table = config
                .as_table()
                .ok_or_else(|| cargo_error(format!("[target.{target}] must be a table")));
            (Some(target.as_str()), table)
        },
    ));
    let mut out = Vec::new();
    for (target, table) in configs {
        let table = table?;
        // Cargo still reads the underscore spellings before edition 2024.
        for kind in [
            "dependencies",
            "dev-dependencies",
            "build-dependencies",
            "dev_dependencies",
            "build_dependencies",
        ] {
            let Some(dependencies) = table.get(kind) else {
                continue;
            };
            let dependencies = dependencies
                .as_table()
                .ok_or_else(|| cargo_error(format!("[{kind}] must be a table")))?;
            for (key, value) in dependencies {
                if !(value.is_str() || value.is_table()) {
                    return Err(cargo_error(format!(
                        "{key} in [{kind}] must be a version string or a table"
                    )));
                }
                let package = match value.get("package") {
                    Some(package) => package.as_str().ok_or_else(|| {
                        cargo_error(format!("{key} in [{kind}]: package must be a string"))
                    })?,
                    None => key,
                };
                let source = if let Some(&(package, library)) =
                    PACKAGES.iter().find(|(sdk, _)| *sdk == package)
                {
                    sdk_source(key, package, value).map_err(cargo_error)?;
                    CargoSource::Sdk { package, library }
                } else {
                    for selector in [
                        "git",
                        "registry",
                        "registry-index",
                        "branch",
                        "rev",
                        "tag",
                        "workspace",
                    ] {
                        if value.get(selector).is_some() {
                            return Err(cargo_error(format!(
                                "{key}: {selector} source is refused; use crates.io with Cargo.lock"
                            )));
                        }
                    }
                    if package == "sunrise-client" {
                        return Err(ProjectError::GameDependency {
                            mod_id: mod_id.into(),
                            key: key.clone(),
                        });
                    }
                    if let Some(path) = value.get("path") {
                        let path = path.as_str().ok_or_else(|| {
                            cargo_error(format!("{key}: dependency path must be a string"))
                        })?;
                        if let Some(builtin_dir) =
                            sunrise_mod_package::native_route::builtin_sdk_package(path)
                        {
                            CargoSource::BuiltinLibrary {
                                package: package.into(),
                                library: builtin_dir.replace('-', "_"),
                            }
                        } else {
                            CargoSource::Local {
                                package: package.into(),
                                path: path.into(),
                            }
                        }
                    } else {
                        let version = value
                            .as_str()
                            .or_else(|| value.get("version").and_then(toml::Value::as_str));
                        CargoSource::Registry {
                            package: package.into(),
                            version: version.map(str::to_owned),
                        }
                    }
                };
                out.push(CargoDependency {
                    target: target.map(str::to_owned),
                    kind,
                    key: key.clone(),
                    source,
                });
            }
        }
    }
    Ok(out)
}

/// Add the mod libraries and their generated internals facades to the discovery workspace.
/// Discovery checks the library targets, so it does not stage a game executable.
pub fn stage(
    stage: &Path,
    projects: &[Project<'_>],
    declared: &[Vec<super::dependencies::Dependency>],
    resolution: &super::dependencies::Resolution,
    catalog: &internals::Catalog,
) -> Result<bool, String> {
    let mods: Vec<_> = resolution
        .order
        .iter()
        .map(|&i| (i, &projects[i]))
        .collect();
    if mods.is_empty() {
        return Ok(false);
    }
    let facades = catalog
        .prepare(mods.iter().map(|(_, project)| &project.bundle.manifest))
        .map_err(|e| e.to_string())?;
    let packages: std::collections::HashMap<_, _> = mods
        .iter()
        .map(|(_, project)| (project.bundle.manifest.id.as_str(), project.package.clone()))
        .collect();
    let mut members = Vec::new();
    for (index, project) in mods {
        let bundle = project.bundle;
        let relative = format!("native-api/{}", bundle.manifest.id);
        let dest = stage.join(&relative);
        super::copy_bundle(bundle, &dest)?;

        let path = dest.join("Cargo.toml");
        let mut manifest = project.cargo.clone();
        for (api, package, _) in project.sdk_dependencies() {
            let table = api.table_mut(&mut manifest);
            let dependency = table.get_mut(&api.key).expect("parsed dependency");
            let mut rewritten = path_dep(&if package == INTERNALS_PACKAGE {
                format!("../../{}", internals::relative(&bundle.manifest.id))
            } else {
                format!("../../crates/{package}")
            });
            if let Some(old) = dependency.as_table() {
                // A renamed dependency also needs its package name.
                for key in ["package", "features", "default-features"] {
                    if let Some(value) = old.get(key) {
                        rewritten.insert(key.into(), value.clone());
                    }
                }
            }
            if package == INTERNALS_PACKAGE {
                rewritten.insert(
                    "package".into(),
                    internals::package(&bundle.manifest.id).into(),
                );
            }
            *dependency = toml::Value::Table(rewritten);
            // Cargo treats a key differing from `package` as the crate's alias. Preserve the
            // facade's library name when giving its per-mod package a unique name.
            if package == INTERNALS_PACKAGE && api.key == INTERNALS_PACKAGE {
                let value = table.remove(&api.key).expect("rewritten dependency");
                table.insert("internals".into(), value);
            }
        }
        for (builtin, package, _) in project.builtin_library_entries() {
            let table = builtin.table_mut(&mut manifest);
            let dependency = table.get_mut(&builtin.key).expect("parsed dependency");
            let mut rewritten = path_dep(&format!("../../builtin/{package}"));
            if let Some(old) = dependency.as_table() {
                for key in ["package", "features", "default-features"] {
                    if let Some(value) = old.get(key) {
                        rewritten.insert(key.into(), value.clone());
                    }
                }
            }
            *dependency = toml::Value::Table(rewritten);
        }
        let targets: Vec<_> = declared[index]
            .iter()
            .map(|dependency| super::dependencies::Package {
                dependency,
                package: packages.get(dependency.id.as_str()).map(String::as_str),
            })
            .collect();
        super::dependencies::rewrite(&bundle.manifest.id, &mut manifest, &targets)
            .map_err(|e| e.to_string())?;
        write(&path, &manifest)?;
        if internals::needed(&bundle.manifest) || project.uses_internals() {
            internals::stage(stage, project, &facades[bundle.manifest.id.as_str()])?;
            members.push(internals::relative(&bundle.manifest.id));
        }
        members.push(relative);
    }
    let root = stage.join("Cargo.toml");
    let mut workspace = read(&root)?;
    let list = workspace
        .get_mut("workspace")
        .and_then(|w| w.get_mut("members"))
        .and_then(toml::Value::as_array_mut)
        .ok_or("workspace has no members")?;
    list.extend(members.into_iter().map(toml::Value::String));
    write(&root, &workspace)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> std::path::PathBuf {
        let name = std::thread::current().name().unwrap().replace(':', "-");
        let dir = super::super::tests::dir(&name);
        super::super::tests::write_bundle(&dir, "example", "");
        fs::write(dir.join("Cargo.toml"), "[package]\nname='example-mod'\nversion='9.0.0'\nedition='2024'\n[dependencies]\nsunrise-mod-api={path='.sunrise/sdk/api/crates/sunrise-mod-api'}\n").unwrap();
        dir
    }

    #[test]
    fn builtin_library_cargo_dep_requires_matching_manifest_dependency_by_mod_id() {
        let dir = super::super::tests::dir("builtin-lib-dep-check");
        // Built-in library whose mod id differs from its crate name (`gecko_id` vs `geckolib`).
        let mut sdk: super::super::prebuilt::Identity = serde_json::from_str(
            r#"{
              "commit": "deadbeef",
              "rustc": "rustc 1.90.0",
              "target": "x86_64-unknown-linux-gnu",
              "side": "client",
              "registry_lock": "",
              "registry_patches": {},
              "native_links": [],
              "builtin_libraries": [{
                "id": "gecko_id",
                "package": "geckolib",
                "crate": "geckolib",
                "version": "5.0.0",
                "side": "both",
                "dir": "extras/libraries/geckolib"
              }],
              "facade_crates": [],
              "game_features": [],
              "slices": { "runtime": [], "api": [], "engine": [] }
            }"#,
        )
        .unwrap();
        let mut libs = std::collections::HashMap::new();
        libs.insert("geckolib".into(), dir.join("libgeckolib.rlib"));

        // 1. Declaring the crate name (`geckolib`) instead of the mod id (`gecko_id`) is refused.
        super::super::tests::write_bundle(&dir, "addon_wrong_key", "");
        let base_toml = fs::read_to_string(dir.join("sunrise-mod.toml")).unwrap();
        fs::write(
            dir.join("sunrise-mod.toml"),
            format!("{base_toml}\n[dependencies]\ngeckolib = \"^5\"\n"),
        )
        .unwrap();
        let cargo_toml = "[package]\nname='addon-missing'\nversion='1.0.0'\nedition='2024'\n[dependencies]\nsunrise-mod-api={path='.sunrise/sdk/api/crates/sunrise-mod-api'}\ngeckolib={path='.sunrise/sdk/api/builtin/geckolib'}\n";
        fs::write(dir.join("Cargo.toml"), cargo_toml).unwrap();
        let bundle = Bundle {
            dir: dir.clone(),
            manifest: sunrise_mod_package::Manifest::parse(
                &fs::read_to_string(dir.join("sunrise-mod.toml")).unwrap(),
            )
            .unwrap(),
        };
        let project = Project::read(&bundle).unwrap();
        let mut identities = super::super::library_record::Identities::default();
        let err = super::super::prebuilt::validate_and_seed_builtins(
            &sdk,
            &[project],
            &[0],
            &libs,
            &mut identities,
        )
        .unwrap_err();
        assert!(
            err.contains("E_BUILTIN_DEP_UNDECLARED"),
            "expected E_BUILTIN_DEP_UNDECLARED, got: {err}"
        );

        // 2. Both required and optional built-in deps go through `build_dependencies` ->
        //    `validate_and_seed_builtins` -> `linked_dependency_ids` -> stamped identity, and
        //    produce the exact `builtin_identity` hash checked by `native_libraries::verify_dependencies`.
        sdk.builtin_libraries[0].id = "geckolib".into();
        for (label, dep_line, expect_in_build_deps) in [
            ("required", r#"geckolib = "^5""#, false),
            (
                "optional",
                r#"geckolib = { version = "^5", optional = true }"#,
                true,
            ),
        ] {
            let dir2 = super::super::tests::dir(&format!("builtin-lib-dep-ok-{label}"));
            super::super::tests::write_bundle(&dir2, "addon_ok", "");
            let base_toml2 = fs::read_to_string(dir2.join("sunrise-mod.toml")).unwrap();
            fs::write(
                dir2.join("sunrise-mod.toml"),
                format!("{base_toml2}\n[dependencies]\n{dep_line}\n"),
            )
            .unwrap();
            fs::write(dir2.join("Cargo.toml"), cargo_toml).unwrap();
            let bundle2 = Bundle {
                dir: dir2.clone(),
                manifest: sunrise_mod_package::Manifest::parse(
                    &fs::read_to_string(dir2.join("sunrise-mod.toml")).unwrap(),
                )
                .unwrap(),
            };
            let project2 = Project::read(&bundle2).unwrap();
            let declared = sunrise_mod_package::dependencies::build_dependencies(
                &bundle2.manifest,
                sunrise_mod_package::manifest::Side::Client,
                |id| id == bundle2.manifest.id,
            );
            assert_eq!(
                declared.iter().any(|d| d.id == "geckolib"),
                expect_in_build_deps
            );

            sdk.builtin_libraries[0].version = "5.0.0".into();
            let mut id_a = super::super::library_record::Identities::default();
            super::super::prebuilt::validate_and_seed_builtins(
                &sdk,
                std::slice::from_ref(&project2),
                &[0],
                &libs,
                &mut id_a,
            )
            .unwrap();
            let linked = super::super::prebuilt::linked_dependency_ids(&declared, &project2, &sdk);
            assert_eq!(linked, vec!["geckolib"], "case {label}");
            let stamped_a = id_a.next(
                sdk.commit(),
                "addon_ok",
                "1.0.0",
                "src",
                linked.iter().copied(),
            );
            let parsed = sunrise_mod_package::library_identity::LibraryIdentity::parse(
                id_a.recorded("addon_ok"),
            )
            .expect("valid stamped identity");
            let deps = parsed.dependencies().expect("valid dependencies field");
            let expected_builtin = sunrise_mod_package::library_identity::builtin_identity(
                sdk.commit(),
                "geckolib",
                "5.0.0",
            );
            let expected_hash = format!(
                "{:x}",
                <sha2::Sha256 as sha2::Digest>::digest(expected_builtin.as_bytes())
            );
            assert_eq!(deps, vec![("geckolib", expected_hash.as_str())]);

            // Changing the built-in version changes the stamped dependent identity.
            sdk.builtin_libraries[0].version = "5.0.1".into();
            let mut id_b = super::super::library_record::Identities::default();
            super::super::prebuilt::validate_and_seed_builtins(
                &sdk,
                std::slice::from_ref(&project2),
                &[0],
                &libs,
                &mut id_b,
            )
            .unwrap();
            let linked_b =
                super::super::prebuilt::linked_dependency_ids(&declared, &project2, &sdk);
            let stamped_b = id_b.next(
                sdk.commit(),
                "addon_ok",
                "1.0.0",
                "src",
                linked_b.iter().copied(),
            );
            assert_ne!(stamped_a, stamped_b);
        }
    }

    #[test]
    #[ignore = "daily: starts rustc"]
    fn wrapper_owns_holder_marker() {
        let dir = fixture();
        let source = dir.join("main.rs");
        let output = dir.join(std::env::consts::EXE_SUFFIX.to_owned() + "wrapper");
        let library_source = dir.join("library.rs");
        fs::write(&library_source, "pub mod holder { pub static CAPABILITY: [u8; 26] = *b\"sunrise-private-holder-v2;\"; }").unwrap();
        let library = dir.join(format!(
            "{}sunrise_mod_package{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        ));
        assert!(
            std::process::Command::new("rustc")
                .args([
                    "--crate-type=dylib",
                    "--crate-name=sunrise_mod_package",
                    "-Cprefer-dynamic"
                ])
                .arg(&library_source)
                .arg("-o")
                .arg(&library)
                .status()
                .unwrap()
                .success()
        );
        let template =
            "fn main() { std::hint::black_box(&sunrise_mod_package::holder::CAPABILITY); }";
        fs::write(&source, main_rs(template, &[])).unwrap();
        assert!(
            std::process::Command::new("rustc")
                .args(["--edition=2021", "-O", "-Cprefer-dynamic", "--extern"])
                .arg(format!("sunrise_mod_package={}", library.display()))
                .arg(&source)
                .arg("-o")
                .arg(&output)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            fs::read(&output)
                .unwrap()
                .windows(26)
                .any(|w| w == b"sunrise-private-holder-v2;")
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn projects_refuse_a_game_dependency_and_need_the_mod_api() {
        let dir = fixture();
        for (dependencies, game) in [
            (
                "[dependencies]\nsunrise-mod-api={path='.sunrise/sdk/api/crates/sunrise-mod-api'}\nsunrise-client='0.1'",
                Some("sunrise-client"),
            ),
            (
                "[dependencies.api]\npackage='sunrise-mod-api'\npath='.sunrise/sdk/api/crates/sunrise-mod-api'\n[target.'cfg(unix)'.dependencies.game]\npackage='sunrise-client'\nversion='0.1'",
                Some("game"),
            ),
            ("[dependencies]\nserde='1'", None),
            (
                "[target.'cfg(unix)'.dependencies]\nsunrise-mod-api={path='.sunrise/sdk/api/crates/sunrise-mod-api'}",
                None,
            ),
        ] {
            let text = format!("[package]\nname='example-mod'\nversion='1.0.0'\n{dependencies}\n");
            fs::write(dir.join("Cargo.toml"), text).unwrap();
            let bundle = super::super::bundle_in(&dir).unwrap().unwrap();
            let error = Project::read(&bundle).err().unwrap();
            match game {
                Some(game) => assert!(
                    matches!(&error, ProjectError::GameDependency { mod_id, key } if mod_id == "example" && key == game),
                    "{error}"
                ),
                None => assert!(
                    matches!(&error, ProjectError::ApiDependency { .. }),
                    "{error}"
                ),
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_sdk_is_taken_only_by_its_path_form_and_every_other_form_is_refused_by_name() {
        let dir = fixture();
        for (form, refusal) in [
            ("{ path = '.sunrise/sdk/api/crates/sunrise-mod-api' }", None),
            (
                "{ path = '.sunrise/sdk/api/crates/sunrise-mod-api', features = ['testing'] }",
                None,
            ),
            (
                "{ git = 'https://github.com/arismoko/horizon', rev = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa' }",
                Some(
                    "example: E_SDK_SOURCE: sunrise-mod-api: the SDK is no longer named by git; write sunrise-mod-api = { path = \".sunrise/sdk/api/crates/sunrise-mod-api\" }",
                ),
            ),
            (
                "'0.1'",
                Some(
                    "example: E_SDK_SOURCE: sunrise-mod-api: a version names no source, so Cargo would take sunrise-mod-api from crates.io",
                ),
            ),
            (
                "{ version = '0.1', features = ['testing'] }",
                Some("example: E_SDK_SOURCE: sunrise-mod-api: a version names no source"),
            ),
            (
                "{ workspace = true }",
                Some("example: E_SDK_SOURCE: sunrise-mod-api: workspace does not name the SDK"),
            ),
        ] {
            let text = format!(
                "[package]\nname='example-mod'\nversion='1.0.0'\n[dependencies]\nsunrise-mod-api = {form}\n"
            );
            fs::write(dir.join("Cargo.toml"), text).unwrap();
            let bundle = super::super::bundle_in(&dir).unwrap().unwrap();
            match (Project::read(&bundle), refusal) {
                (Ok(_), None) => {}
                (Err(error), Some(refusal)) => {
                    assert!(error.to_string().starts_with(refusal), "{error}")
                }
                (result, _) => panic!("{form}: {:?}", result.err()),
            }
        }
        // A path to the engine's own source leaves the package, so reading the package refuses it.
        fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname='example-mod'\nversion='1.0.0'\n[dependencies]\nsunrise-mod-api = { path = '../sunrise/crates/sunrise-mod-api' }\n",
        )
        .unwrap();
        let error = super::super::bundle_in(&dir).err().unwrap();
        assert!(error.contains("leaves the package"), "{error}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn generates_only_tool_contract_tables_without_mutating_package() {
        let dir = fixture();
        let path = dir.join(sunrise_mod_package::manifest::MANIFEST);
        let text = fs::read_to_string(&path).unwrap()
            + "[[native.module]]\nid='test'\nfile='crates/sunrise-client/src/game.rs'\nname='support'\nsource='src/lib.rs'\n";
        fs::write(&path, &text).unwrap();
        let bundle = super::super::bundle_in(&dir).unwrap().unwrap();
        assert!(bundle.needs_mixins());
        super::super::package::tool_manifest(&bundle).unwrap();
        let value = read(&dir.join(super::super::MANIFEST)).unwrap();
        assert!(!value.contains_key("api"));
        assert!(!value.contains_key("native"));
        assert!(value.contains_key("module"));
        assert!(!value.contains_key("injection"));
        assert_eq!(value["mod"]["id"].as_str(), Some("example"));
        assert_eq!(fs::read_to_string(path).unwrap(), text);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn generated_main_keeps_mod_order() {
        let template =
            include_str!("../../../crates/sunrise-client/src/native_mod_entry.rs.template");
        let dir = fixture();
        let mut base = sunrise_mod_package::Package::read(&dir).unwrap().manifest;
        base.id = "base".into();
        base.version = semver::Version::new(1, 2, 3);
        base.side = mod_vocab::Side::Both;
        let mut extra = base.clone();
        extra.id = "extra".into();
        extra.version = semver::Version::new(2, 0, 0);
        extra.side = mod_vocab::Side::Client;
        let mods = [&base, &extra];
        for count in 0..=2 {
            let text = main_rs(template, &mods[..count]);
            let padded = ["/* MOD_ENTRIES */", "/* BUILT_MODS */"]
                .into_iter()
                .fold(template.to_owned(), |text, marker| {
                    text.replace(marker, &format!("    {marker}"))
                });
            assert_eq!(main_rs(&padded, &mods[..count]), text);
            let facts: Vec<_> = text
                .lines()
                .filter(|line| line.contains(" => mod_"))
                .collect();
            assert_eq!(
                facts,
                &[
                    "        \"base\" => mod_0::hooks,",
                    "        \"extra\" => mod_1::hooks,",
                ][..count]
            );
            let inventory: Vec<_> = text
                .lines()
                .filter(|line| line.contains("BuiltMod {"))
                .collect();
            assert_eq!(
                inventory,
                &[
                    "    mod_api::__private::native::BuiltMod { id: \"base\", version: \"1.2.3\", side: mod_api::Side::Both },",
                    "    mod_api::__private::native::BuiltMod { id: \"extra\", version: \"2.0.0\", side: mod_api::Side::Client },",
                ][..count]
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn discovery_stages_a_library_and_its_facade_without_a_game_entry_template() {
        let dir = fixture();
        let workspace = tempfile::tempdir_in(dir.parent().unwrap()).unwrap();
        let stage_dir = workspace.path();
        fs::write(stage_dir.join("Cargo.toml"), "[workspace]\nmembers = []\n").unwrap();
        let cargo = dir.join("Cargo.toml");
        fs::write(
            &cargo,
            format!(
                "{}sunrise-internals={{path='.sunrise/sdk/api/crates/sunrise-internals'}}\n",
                fs::read_to_string(&cargo).unwrap()
            ),
        )
        .unwrap();
        let manifest = dir.join(sunrise_mod_package::manifest::MANIFEST);
        let source = fs::read_to_string(&manifest).unwrap();
        fs::write(
            &manifest,
            format!("{source}\n[dependencies]\ncontent='^1'\n"),
        )
        .unwrap();
        let bundle = super::super::bundle_in(&dir).unwrap().unwrap();
        let project = Project::read(&bundle).unwrap();
        let catalog = internals::Catalog {
            discovery: true,
            ..Default::default()
        };
        let side = sunrise_mod_package::manifest::Side::Both;
        let declared =
            super::super::dependencies::build_dependencies(&bundle.manifest, side, |_| false);
        let resolution =
            super::super::dependencies::resolve_links(&[super::super::dependencies::Mod {
                id: &bundle.manifest.id,
                version: &bundle.manifest.version,
                code: true,
                dependencies: &declared,
            }])
            .unwrap();
        assert!(stage(stage_dir, &[project], &[declared], &resolution, &catalog).unwrap());
        let root = read(&stage_dir.join("Cargo.toml")).unwrap();
        assert_eq!(
            root["workspace"]["members"].as_array().unwrap(),
            &[
                "native-internals/example".into(),
                "native-api/example".into()
            ]
        );
        let lib = read(&stage_dir.join("native-api/example/Cargo.toml")).unwrap();
        assert!(lib["dependencies"].get("content").is_none());
        assert_eq!(
            lib["dependencies"]["internals"]["path"].as_str(),
            Some("../../native-internals/example")
        );
        assert!(
            stage_dir
                .join("native-internals/example/src/lib.rs")
                .is_file()
        );
        assert!(!stage_dir.join("crates/native-game").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    /// A project's own Cargo configuration folder is left out of the staged copy, not refused,
    /// while its other files, a toolchain file among them, are staged: the build runs the
    /// pinned toolchain's own Cargo, which reads no toolchain file.
    #[test]
    fn local_cargo_config_stays_out_of_the_staged_mod_and_other_project_files_go_in() {
        let dir = fixture();
        fs::create_dir_all(dir.join(".cargo")).unwrap();
        fs::write(
            dir.join(".cargo/config.toml"),
            "[source.crates-io]\nreplace-with='local'\n",
        )
        .unwrap();
        fs::write(
            dir.join("rust-toolchain.toml"),
            "[toolchain]\nchannel='nightly'\n",
        )
        .unwrap();
        let bundle = super::super::bundle_in(&dir).unwrap().unwrap();
        Project::read(&bundle).unwrap();
        let staged = tempfile::tempdir().unwrap();
        super::super::copy_bundle(&bundle, staged.path()).unwrap();
        assert!(staged.path().join("src/lib.rs").is_file());
        assert!(!staged.path().join(".cargo").exists());
        assert!(staged.path().join("rust-toolchain.toml").is_file());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn api_only_skips_mixins() {
        let dir = fixture();
        let bundle = super::super::bundle_in(&dir).unwrap().unwrap();
        assert!(!bundle.needs_mixins());
        fs::remove_dir_all(dir).unwrap();
    }
}
