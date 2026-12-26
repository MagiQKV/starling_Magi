use crate::source;
use mod_source::{
    index::{Index, LoadedItems},
    modules::{ModuleVariant, cfg_atom, cfg_conditions, evaluate_cfg, walk_module_variants},
};
use std::{
    borrow::Borrow,
    cell::{OnceCell, RefCell},
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
    rc::Rc,
};
use syn::Item;

/// The non-test builds that still agree on every predicate the check has needed so far.
/// Target facts stay together; feature and custom cfgs split independently when encountered.
#[derive(Clone, Default)]
pub(super) struct Build {
    facts: BuildFacts,
    unknown: RefCell<Option<String>>,
}

#[derive(Clone, Default, PartialEq, Eq, Hash)]
struct BuildFacts {
    targets: Vec<Rc<BTreeSet<String>>>,
    values: BTreeMap<String, bool>,
}

impl Build {
    pub(super) fn from_targets(targets: &[String]) -> Result<Self, String> {
        if targets.is_empty() {
            return Err("expected at least one supported target's rustc --print cfg output".into());
        }
        let targets = targets
            .iter()
            .map(|output| {
                output
                    .lines()
                    .filter(|line| !line.is_empty())
                    .map(|line| {
                        cfg_atom(line)
                            .map_err(|error| format!("invalid target cfg {line:?}: {error}"))
                    })
                    .collect::<Result<BTreeSet<_>, _>>()
                    .map(Rc::new)
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            facts: BuildFacts {
                targets,
                ..BuildFacts::default()
            },
            ..Self::default()
        })
    }

    pub(super) fn split(&self) -> Option<[Self; 2]> {
        let atom = self.unknown.take()?;
        Some([true, false].map(|value| {
            let mut build = self.clone();
            if is_target_atom(&atom) {
                build
                    .facts
                    .targets
                    .retain(|target| target.contains(&atom) == value);
            } else {
                build.facts.values.insert(atom.clone(), value);
            }
            build
        }))
    }

    pub(super) fn evaluate(&self, predicate: &str) -> Option<bool> {
        let mut missing = None;
        let value = evaluate_cfg(predicate, |atom| {
            let known = if atom == "test" {
                Some(false)
            } else if is_target_atom(atom) {
                let mut values = self
                    .facts
                    .targets
                    .iter()
                    .map(|target| target.contains(atom));
                values
                    .next()
                    .and_then(|first| values.all(|value| value == first).then_some(first))
            } else {
                self.facts.values.get(atom).copied()
            };
            if known.is_none() {
                missing.get_or_insert_with(|| atom.to_owned());
            }
            known
        });
        if value.is_none()
            && let Some(missing) = missing
        {
            self.unknown.borrow_mut().get_or_insert(missing);
        }
        value
    }

    fn permits(&self, conditions: &[String]) -> bool {
        !conditions
            .iter()
            .any(|condition| self.evaluate(condition) == Some(false))
    }

    pub(super) fn enabled(&self, attrs: &[syn::Attribute]) -> bool {
        self.permits(&cfg_conditions(attrs))
    }

    pub(super) fn is_disabled(&self, atom: &str) -> bool {
        self.facts.values.get(atom) == Some(&false)
    }
}

fn is_target_atom(atom: &str) -> bool {
    matches!(atom, "unix" | "windows") || atom.starts_with("target_")
}

struct PackageVariants {
    variants: Vec<ModuleVariant>,
    by_module: HashMap<String, Vec<usize>>,
}

const CRATES: &[(&str, &str)] = &[
    ("sunrise_client", ""),
    ("sunrise_client_gameplay", ""),
    ("sunrise_gameplay", ""),
    ("sunrise_gameplay_common", ""),
    ("sunrise_client_lib", ""),
    ("sunrise_client_render", ""),
    ("sunrise_mod_render", ""),
    ("sunrise_mod_vocab", ""),
    ("sunrise_sim", ""),
    ("sunrise_world", ""),
];

/// Index packages by Cargo's library roots (including client-lib's out-of-package root).
/// Keep the parsed module snapshot produced by discovery so lookups and semantic scans reuse it.
pub(super) struct Sources<'a> {
    root: &'a Path,
    files: HashMap<&'static str, OnceCell<Result<PackageVariants, String>>>,
}

impl<'a> Sources<'a> {
    pub(super) fn new(root: &'a Path) -> Self {
        Self {
            root,
            files: CRATES
                .iter()
                .map(|&(package, _)| (package, OnceCell::new()))
                .collect(),
        }
    }

    pub(super) fn index<'s>(&'s self, build: &'s Build) -> Index<'s> {
        self.binding_index(build, false)
    }

    pub(super) fn binding_index<'s>(
        &'s self,
        build: impl Borrow<Build> + Clone + 's,
        types: bool,
    ) -> Index<'s> {
        let filter_build = build.clone();
        Index::new(self.root, &[], CRATES)
            .loading_items(move |krate, path| {
                let path = path.join("::");
                // Capture the first undecided module gate even if the caller already has a
                // decision pending. A later caller might reach this module before finding any.
                let state = build.borrow();
                let earlier = state.unknown.take();
                let items = self.items(state, krate, &path).and_then(|items| {
                    let items = items.ok_or_else(|| {
                        format!("module {krate}::{path} was not declared in this build")
                    })?;
                    Ok(items
                        .filter_map(|item| match item {
                            Item::Fn(item) => Some(Item::Fn(item.clone())),
                            Item::Struct(item) => Some(Item::Struct(item.clone())),
                            Item::Enum(_) | Item::Union(_) | Item::Type(_) | Item::Trait(_)
                                if types =>
                            {
                                Some(item.clone())
                            }
                            Item::Use(item) => Some(Item::Use(item.clone())),
                            Item::Mod(item) => Some(Item::Mod(syn::ItemMod {
                                vis: item.vis.clone(),
                                ident: item.ident.clone(),
                                content: None,
                                attrs: item.attrs.clone(),
                                unsafety: item.unsafety,
                                mod_token: item.mod_token,
                                semi: item.semi,
                            })),
                            _ => None,
                        })
                        .collect())
                });
                let observed = state.unknown.replace(earlier);
                let on_reuse = observed.map(|atom| {
                    state
                        .unknown
                        .borrow_mut()
                        .get_or_insert_with(|| atom.clone());
                    let build = build.clone();
                    Box::new(move || {
                        build
                            .borrow()
                            .unknown
                            .borrow_mut()
                            .get_or_insert_with(|| atom.clone());
                    }) as Box<dyn Fn() + 's>
                });
                items.map(|items| LoadedItems { items, on_reuse })
            })
            .filtering_items(move |item| {
                let build = filter_build.borrow();
                match item {
                    Item::Fn(item) => build.enabled(&item.attrs),
                    Item::Struct(item) => build.enabled(&item.attrs),
                    Item::Enum(item) => build.enabled(&item.attrs),
                    Item::Union(item) => build.enabled(&item.attrs),
                    Item::Type(item) => build.enabled(&item.attrs),
                    Item::Trait(item) => build.enabled(&item.attrs),
                    Item::Use(item) => build.enabled(&item.attrs),
                    Item::Mod(item) => build.enabled(&item.attrs),
                    _ => true,
                }
            })
    }

    pub(super) fn binding_indexes(&self) -> BindingIndexes<'_> {
        BindingIndexes {
            sources: self,
            indexes: HashMap::new(),
        }
    }

    fn package_variants(&self, package: &str) -> Result<&PackageVariants, String> {
        let root = self.root;
        let parse = |path: &Path, text: &str| {
            let parsed = if package == "sunrise_mod_vocab" {
                syn::parse_file(&crate::exports::expand(root, text)?)
            } else {
                syn::parse_file(text)
            };
            parsed.map_err(|error| format!("{}: {error}", path.display()))
        };
        self.files
            .get(package)
            .ok_or_else(|| format!("{package} is not a crate the mod API builds on"))?
            .get_or_init(|| {
                let (_, lib) = source::crate_root(root, package)?;
                let dir = lib
                    .parent()
                    .expect("a library file has a folder")
                    .to_owned();
                let variants =
                    walk_module_variants(package.to_owned(), lib, dir, false, false, parse)?;
                let mut by_module: HashMap<String, Vec<usize>> = HashMap::new();
                for (index, variant) in variants.iter().enumerate() {
                    by_module
                        .entry(variant.file.module.clone())
                        .or_default()
                        .push(index);
                }
                Ok(PackageVariants {
                    variants,
                    by_module,
                })
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    pub(super) fn variants(&self, package: &str) -> Result<&[ModuleVariant], String> {
        Ok(&self.package_variants(package)?.variants)
    }

    pub(super) fn items<'s>(
        &'s self,
        build: &'s Build,
        package: &str,
        module: &str,
    ) -> Result<Option<impl Iterator<Item = &'s Item>>, String> {
        let files = self.package_variants(package)?;
        let path = if module.is_empty() {
            package.to_owned()
        } else {
            format!("{package}::{module}")
        };
        let indices = files.by_module.get(&path).map(Vec::as_slice).unwrap_or(&[]);
        // Resolve aliases and globs only if there isn't a declared module at this path.
        if !indices
            .iter()
            .any(|&index| build.permits(&files.variants[index].file.cfg))
        {
            return Ok(None);
        }
        Ok(Some(
            indices
                .iter()
                .map(move |&index| &files.variants[index])
                .filter(move |variant| build.permits(&variant.file.cfg))
                .flat_map(|variant| &variant.items),
        ))
    }
}

/// Reuse the module table only for identical cfg facts. Each attempt consumes its own
/// first unknown with `Build::split`; item predicates still run at the point of use.
pub(super) struct BindingIndexes<'a> {
    sources: &'a Sources<'a>,
    indexes: HashMap<BuildFacts, (Rc<Build>, Index<'a>)>,
}

impl<'a> BindingIndexes<'a> {
    pub(super) fn for_build(&mut self, build: Build) -> (&Build, &mut Index<'a>) {
        let sources = self.sources;
        let (build, index) = self.indexes.entry(build.facts.clone()).or_insert_with(|| {
            let build = Rc::new(build);
            let index = sources.binding_index(Rc::clone(&build), true);
            (build, index)
        });
        (build, index)
    }
}
