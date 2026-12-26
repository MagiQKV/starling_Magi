//! The staged internals view (#589). Source copies only: the working tree keeps its visibility.
use crate::source::{ENTRY_DOMAIN, SourceLayout};
use proc_macro2::Span;
use quote::{ToTokens, quote};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    fs,
    path::{Path, PathBuf},
};
use syn::{Fields, ImplItem, Item, Visibility, spanned::Spanned, visit::Visit};

/// One exposed signature or a reachable lower-crate type shape.
#[derive(Debug, serde::Serialize, PartialEq, Eq)]
pub struct Internal {
    pub path: String,
    pub kind: &'static str,
    /// The `cfg` it exists under (`all(...)` of several), empty where every build has it: a
    /// guarded alternative is listed under its own condition, not in place of the other.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cfg: String,
    pub signature: String,
    pub hash: String,
    /// A reachable lower-crate type's layout, without exposing it to native mods.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub shape_only: bool,
    /// Why this reachable layout cannot be accessed by the generated game table.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opaque_reason: Option<&'static str>,
    /// Type and called-value paths resolved through imports, keyed by their source spelling.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub refs: BTreeMap<String, String>,
}

/// The result of widening a source copy, including the deterministic manifest.
#[derive(Debug, Default)]
pub struct Widened {
    pub entries: Vec<Internal>,
    /// Items whose visibility actually changed, grouped by kind.
    pub changed: BTreeMap<&'static str, usize>,
    pub files: usize,
}

struct Source {
    path: PathBuf,
    text: String,
    lines: Vec<usize>,
    parsed: syn::File,
    edits: BTreeMap<usize, (usize, &'static str)>,
    annotations: BTreeMap<usize, (usize, String)>,
}

impl Source {
    fn rendered(mut self) -> String {
        let mut edits = Vec::new();
        for (start, (end, _)) in self.edits {
            edits.push((
                start,
                1,
                end,
                if start == end { "pub " } else { "pub" }.to_owned(),
            ));
        }
        for (start, (end, text)) in self.annotations {
            edits.push((start, 0, end, text));
        }
        edits.sort_by_key(|(start, order, _, _)| (*start, *order));
        for (start, _, end, text) in edits.into_iter().rev() {
            self.text.replace_range(start..end, &text);
        }
        self.text
    }

    fn offset(&self, position: proc_macro2::LineColumn) -> usize {
        crate::source::offset(&self.text, &self.lines, position)
    }

    fn annotate(&mut self, attrs: &[syn::Attribute], start: Span, kind: &str, path: &str) {
        let note = format!("sunrise-internal:{kind}:{path}");
        let attr = format!("#[deprecated(note = {note:?})]\n");
        // Replace an existing deprecation rather than creating a duplicate attribute.
        let existing = attrs.iter().find(|attr| attr.path().is_ident("deprecated"));
        let (start, end) = existing.map_or_else(
            || {
                let offset = self.offset(start.start());
                (offset, offset)
            },
            |attr| {
                (
                    self.offset(attr.span().start()),
                    self.offset(attr.span().end()),
                )
            },
        );
        self.annotations.insert(start, (end, attr));
    }

    fn public(&mut self, vis: &Visibility, start: Span, kind: &'static str) {
        if matches!(vis, Visibility::Public(_)) {
            return;
        }
        let (start, end) = match vis {
            Visibility::Inherited => (self.offset(start.start()), self.offset(start.start())),
            _ => (
                self.offset(vis.span().start()),
                self.offset(vis.span().end()),
            ),
        };
        self.edits.insert(start, (end, kind));
    }
}

type EntryKey = (String, &'static str, String);

#[derive(Clone, Default)]
struct TypeUses {
    paths: BTreeSet<String>,
    parameters: BTreeSet<String>,
}

impl<'ast> Visit<'ast> for TypeUses {
    fn visit_type_path(&mut self, ty: &'ast syn::TypePath) {
        if ty.qself.is_none() {
            let path = ty
                .path
                .segments
                .iter()
                .map(|s| s.ident.to_string())
                .collect::<Vec<_>>()
                .join("::");
            self.paths.insert(if ty.path.leading_colon.is_some() {
                format!("::{path}")
            } else {
                path
            });
        }
        syn::visit::visit_type_path(self, ty);
    }

    // A `dyn Trait` names a listed trait: the object crosses as its method table. A bound of
    // a generic does not.
    fn visit_type_trait_object(&mut self, object: &'ast syn::TypeTraitObject) {
        for bound in &object.bounds {
            if let syn::TypeParamBound::Trait(bound) = bound
                && bound.path.leading_colon.is_none()
                && bound
                    .path
                    .segments
                    .iter()
                    .all(|s| matches!(s.arguments, syn::PathArguments::None))
            {
                self.paths.insert(
                    bound
                        .path
                        .segments
                        .iter()
                        .map(|s| s.ident.to_string())
                        .collect::<Vec<_>>()
                        .join("::"),
                );
            }
        }
        syn::visit::visit_type_trait_object(self, object);
    }

    fn visit_type_param(&mut self, param: &'ast syn::TypeParam) {
        self.parameters.insert(param.ident.to_string());
        syn::visit::visit_type_param(self, param);
    }

    fn visit_block(&mut self, block: &'ast syn::Block) {
        struct Calls<'a>(&'a mut BTreeSet<String>);
        impl<'ast> Visit<'ast> for Calls<'_> {
            fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
                if let syn::Expr::Path(path) = &*call.func {
                    self.0.insert(
                        path.path
                            .segments
                            .iter()
                            .map(|s| s.ident.to_string())
                            .collect::<Vec<_>>()
                            .join("::"),
                    );
                }
                syn::visit::visit_expr_call(self, call);
            }
            fn visit_item(&mut self, _: &'ast Item) {}
        }
        Calls(&mut self.paths).visit_block(block);
    }
    fn visit_expr(&mut self, _: &'ast syn::Expr) {}
    fn visit_item_mod(&mut self, _: &'ast syn::ItemMod) {}
}

impl TypeUses {
    fn item(item: &Item) -> Self {
        let mut uses = Self::default();
        uses.visit_item(item);
        uses
    }
}

#[derive(Default)]
struct Pass {
    layout: SourceLayout,
    source_root: PathBuf,
    sources: Vec<Source>,
    // Whole-file type widening is needed by the ordinary internals walk, but a trait
    // replacement's separately selected declarations must not bring their neighbours along.
    selectively_loaded: BTreeSet<usize>,
    selective_lower: bool,
    /// By path, kind and condition: a field and a method of one name are two entries, and so are
    /// two guarded alternatives of one item.
    entries: BTreeMap<EntryKey, Internal>,
    uses: BTreeMap<EntryKey, (String, TypeUses)>,
    /// The conditions of the module being visited.
    cfg: Vec<String>,
    /// Widening only: the items and fields visited are made public and listed nowhere, for a
    /// lower-crate shape the internals table walks.
    reaching: bool,
    discovery: bool,
    /// The canonical staging root of a lower-crate pass: no source file outside it is read or
    /// edited, whether reached through `include!`, `mod` or `#[path]`.
    root: Option<PathBuf>,
    /// The first fragment a whole-module pass could not read inside an inline module.
    scope_error: Option<String>,
    /// Every `macro_rules!` name the game crate defines: an import of one stays as written,
    /// since only `#[macro_export]` makes such a macro public.
    game_macros: BTreeMap<String, BTreeSet<String>>,
}

/// Crates whose types are the mod API's own: their fields stay private in every build.
const API_CRATES: &[&str] = &["mod_api"];

// Only test-only declarations are excluded. Other cfgs keep their spelling and visibility, and
// each entry records them: changing visibility doesn't select an OS or feature for the build.
use mod_source::modules::{IncludeScope, conditions, literal_include, may_compile, test_only};

/// The attributes a layout's signature keeps: which fields exist, and whether another crate may
/// build it.
fn clean_attrs(attrs: &mut Vec<syn::Attribute>) {
    attrs.retain(|attr| {
        attr.path().is_ident("cfg")
            || attr.path().is_ident("cfg_attr")
            || attr.path().is_ident("non_exhaustive")
    });
}

fn clean_fields(fields: &Fields) -> Fields {
    let mut fields = fields.clone();
    match &mut fields {
        Fields::Named(fields) => {
            fields.named = fields
                .named
                .iter()
                .filter(|field| !test_only(&field.attrs))
                .cloned()
                .collect()
        }
        Fields::Unnamed(fields) => {
            fields.unnamed = fields
                .unnamed
                .iter()
                .filter(|field| !test_only(&field.attrs))
                .cloned()
                .collect()
        }
        Fields::Unit => {}
    }
    for field in &mut fields {
        clean_attrs(&mut field.attrs);
        field.vis = Visibility::Inherited;
    }
    fields
}

/// A trait's signature: its items without docs, defaults or visibility, which are not contract.
fn trait_signature(value: &syn::ItemTrait) -> syn::ItemTrait {
    let mut signature = value.clone();
    signature.attrs.clear();
    signature.vis = Visibility::Inherited;
    for member in &mut signature.items {
        match member {
            syn::TraitItem::Fn(method) => {
                method.attrs.retain(|attr| !attr.path().is_ident("doc"));
                method.default = None;
                method.semi_token = Some(Default::default());
            }
            syn::TraitItem::Const(value) => value.attrs.retain(|attr| !attr.path().is_ident("doc")),
            syn::TraitItem::Type(value) => value.attrs.retain(|attr| !attr.path().is_ident("doc")),
            _ => {}
        }
    }
    signature
}

pub(crate) fn shape_signature(item: &Item) -> Option<Item> {
    match item {
        Item::Trait(value) => Some(Item::Trait(trait_signature(value))),
        Item::Type(value) => {
            let mut value = value.clone();
            value.attrs.clear();
            value.vis = Visibility::Inherited;
            Some(Item::Type(value))
        }
        Item::Struct(value) => {
            let mut value = value.clone();
            value
                .attrs
                .retain(|attr| attr.path().is_ident("non_exhaustive"));
            value.vis = Visibility::Inherited;
            value.fields = clean_fields(&value.fields);
            Some(Item::Struct(value))
        }
        Item::Enum(value) => {
            let mut value = value.clone();
            value
                .attrs
                .retain(|attr| attr.path().is_ident("non_exhaustive"));
            value.vis = Visibility::Inherited;
            value.variants = value
                .variants
                .iter()
                .filter(|variant| !test_only(&variant.attrs))
                .cloned()
                .collect();
            for variant in &mut value.variants {
                clean_attrs(&mut variant.attrs);
                variant.fields = clean_fields(&variant.fields);
            }
            Some(Item::Enum(value))
        }
        _ => None,
    }
}

/// A listed signature's hash: what a mod's declaration pins.
pub(crate) fn signature_hash(signature: &str) -> String {
    Sha256::digest(signature.as_bytes())[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn configuration(outer: &[String], attrs: &[syn::Attribute]) -> String {
    let all: Vec<String> = outer.iter().cloned().chain(conditions(attrs)).collect();
    match &all[..] {
        [] => String::new(),
        [one] => one.clone(),
        many => format!("all({})", many.join(", ")),
    }
}

#[derive(Clone)]
struct Definition {
    module: String,
    cfg: Vec<String>,
    item: Item,
}

#[derive(Default)]
struct Scope {
    names: BTreeSet<String>,
    imports: BTreeMap<String, Vec<String>>,
    globs: BTreeSet<String>,
}

impl Scope {
    fn import(&mut self, prefix: &str, tree: &syn::UseTree) {
        let join = |name: &str| {
            if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}::{name}")
            }
        };
        match tree {
            syn::UseTree::Path(path) => self.import(&join(&path.ident.to_string()), &path.tree),
            syn::UseTree::Name(name) => {
                let (name, path) = if name.ident == "self" {
                    (
                        prefix.rsplit("::").next().unwrap_or(prefix).to_owned(),
                        prefix.to_owned(),
                    )
                } else {
                    (name.ident.to_string(), join(&name.ident.to_string()))
                };
                self.imports.entry(name).or_default().push(path);
            }
            syn::UseTree::Rename(rename) => {
                let path = if rename.ident == "self" {
                    prefix.to_owned()
                } else {
                    join(&rename.ident.to_string())
                };
                self.imports
                    .entry(rename.rename.to_string())
                    .or_default()
                    .push(path);
            }
            syn::UseTree::Glob(_) => {
                self.globs.insert(prefix.to_owned());
            }
            syn::UseTree::Group(group) => {
                for tree in &group.items {
                    self.import(prefix, tree);
                }
            }
        }
    }
}

fn is_std_path(path: &str) -> bool {
    matches!(path, "std" | "core" | "alloc")
        || path.starts_with("std::")
        || path.starts_with("core::")
        || path.starts_with("alloc::")
}

fn is_foreign_prefix(path: &str) -> bool {
    crate::crossing::CROSSING_FOREIGN.iter().any(|(listed, _)| {
        *listed == path
            || listed
                .strip_prefix(path)
                .is_some_and(|rest| rest.starts_with("::"))
    })
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum GlobTarget {
    Module(String),
    Definition(String),
    Std(String),
    ForeignPrefix(String),
}

#[derive(Default)]
struct ResolveState {
    active_imports: BTreeSet<(String, String, usize)>,
    active_ident_depth: BTreeMap<(String, String), usize>,
    active_glob_modules: BTreeSet<String>,
    skips: usize,
}

/// A source-level name index, not a compiler: macros and associated types remain opaque. Crates
/// are loaded only when a signature reaches them; no visibility edits are made through this index.
struct Shapes {
    root: PathBuf,
    roots: BTreeMap<String, PathBuf>,
    loaded: BTreeSet<String>,
    scopes: BTreeMap<String, Scope>,
    definitions: BTreeMap<String, Vec<Definition>>,
    direct_globs: HashMap<String, Vec<GlobTarget>>,
    cache: HashMap<String, HashMap<String, BTreeMap<String, bool>>>,
}

impl Shapes {
    fn new(root: &Path) -> Result<Self, String> {
        let mut roots = BTreeMap::new();
        for package in fs::read_dir(root.join("crates")).map_err(|e| e.to_string())? {
            let package = package.map_err(|e| e.to_string())?.path();
            let Some(name) = package.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if !name.starts_with("sunrise-") || !package.join("Cargo.toml").is_file() {
                continue;
            }
            let (_, lib) = crate::source::crate_root(root, name)?;
            if !lib.is_file() {
                continue;
            }
            let text = fs::read_to_string(package.join("Cargo.toml")).map_err(|e| e.to_string())?;
            let manifest: toml::Value = toml::from_str(&text).map_err(|e| e.to_string())?;
            let name = manifest
                .get("lib")
                .and_then(|lib| lib.get("name"))
                .and_then(toml::Value::as_str)
                .map_or_else(|| name.replace('-', "_"), str::to_owned);
            roots.insert(name, lib);
        }
        Ok(Self {
            root: root.to_owned(),
            roots,
            loaded: BTreeSet::new(),
            scopes: BTreeMap::new(),
            definitions: BTreeMap::new(),
            direct_globs: HashMap::new(),
            cache: HashMap::new(),
        })
    }

    fn load(&mut self, krate: &str) -> Result<(), String> {
        if self.loaded.contains(krate) {
            return Ok(());
        }
        let Some(lib) = self.roots.get(krate) else {
            return Ok(());
        };
        let dir = lib.parent().expect("source parent");
        let files = crate::source::module_files(
            &self.root,
            krate.to_owned(),
            lib.clone(),
            dir.to_owned(),
            false,
        )?;
        self.loaded.insert(krate.to_owned());
        for file in files {
            let text = fs::read_to_string(&file.path)
                .map_err(|e| format!("{}: {e}", file.path.display()))?;
            let parsed = crate::game_modules::parse(&self.root, &file.path, &text)?;
            self.items(&file.module, &file.cfg, &parsed.items);
        }
        Ok(())
    }

    fn items(&mut self, module: &str, cfg: &[String], items: &[Item]) {
        self.scopes.entry(module.to_owned()).or_default();
        for item in items {
            let (ident, attrs) = match item {
                Item::Fn(value) => (&value.sig.ident, &value.attrs),
                Item::Struct(value) => (&value.ident, &value.attrs),
                Item::Enum(value) => (&value.ident, &value.attrs),
                Item::Type(value) => (&value.ident, &value.attrs),
                Item::Union(value) => (&value.ident, &value.attrs),
                Item::Trait(value) => (&value.ident, &value.attrs),
                Item::Mod(value) => (&value.ident, &value.attrs),
                Item::Use(value) if !test_only(&value.attrs) => {
                    self.scopes
                        .get_mut(module)
                        .expect("scope")
                        .import("", &value.tree);
                    continue;
                }
                Item::ExternCrate(value) if !test_only(&value.attrs) => {
                    let name = value
                        .rename
                        .as_ref()
                        .map_or(&value.ident, |(_, name)| name)
                        .to_string();
                    let path = if value.ident == "self" {
                        "crate".to_owned()
                    } else {
                        value.ident.to_string()
                    };
                    self.scopes
                        .get_mut(module)
                        .expect("scope")
                        .imports
                        .entry(name)
                        .or_default()
                        .push(path);
                    continue;
                }
                _ => continue,
            };
            if test_only(attrs) {
                continue;
            }
            self.scopes
                .get_mut(module)
                .expect("scope")
                .names
                .insert(ident.to_string());
            let path = format!("{module}::{ident}");
            if let Item::Mod(value) = item {
                if let Some((_, inner)) = &value.content {
                    let cfg: Vec<_> = cfg.iter().cloned().chain(conditions(attrs)).collect();
                    self.items(&path, &cfg, inner);
                }
            } else if matches!(
                item,
                Item::Struct(_) | Item::Enum(_) | Item::Type(_) | Item::Trait(_)
            ) {
                self.definitions.entry(path).or_default().push(Definition {
                    module: module.to_owned(),
                    cfg: cfg.to_vec(),
                    item: item.clone(),
                });
            }
        }
    }

    fn resolve(&mut self, module: &str, path: &str) -> Result<BTreeMap<String, bool>, String> {
        if let Some(cached) = self.cache.get(module).and_then(|by_path| by_path.get(path)) {
            return Ok(cached.clone());
        }
        let mut state = ResolveState::default();
        let mut resolved = self.resolve_path(module, path, None, &mut state)?;
        resolved.retain(|candidate, _| {
            self.scopes.contains_key(candidate)
                || self.definitions.contains_key(candidate)
                || !is_foreign_prefix(candidate)
                || crate::crossing::foreign(candidate).is_some()
        });
        self.cache
            .entry(module.to_owned())
            .or_default()
            .insert(path.to_owned(), resolved.clone());
        Ok(resolved)
    }

    fn classify_glob_target(&self, path: &str) -> Option<GlobTarget> {
        if self.scopes.contains_key(path) {
            Some(GlobTarget::Module(path.to_owned()))
        } else if self.definitions.contains_key(path) {
            Some(GlobTarget::Definition(path.to_owned()))
        } else if is_std_path(path) {
            Some(GlobTarget::Std(path.to_owned()))
        } else if is_foreign_prefix(path) {
            Some(GlobTarget::ForeignPrefix(path.to_owned()))
        } else {
            None
        }
    }

    fn direct_globs(
        &mut self,
        module: &str,
        state: &mut ResolveState,
    ) -> Result<Vec<GlobTarget>, String> {
        if let Some(cached) = self.direct_globs.get(module) {
            return Ok(cached.clone());
        }
        let krate = module.split("::").next().expect("crate");
        self.load(krate)?;
        let globs: Vec<String> = self
            .scopes
            .get(module)
            .map(|scope| scope.globs.iter().cloned().collect())
            .unwrap_or_default();
        if globs.is_empty() {
            self.direct_globs.insert(module.to_owned(), Vec::new());
            return Ok(Vec::new());
        }
        let had_outer = !state.active_imports.is_empty() || !state.active_glob_modules.is_empty();
        if !state.active_glob_modules.insert(module.to_owned()) {
            state.skips += 1;
            return Ok(Vec::new());
        }
        let skips_before = state.skips;
        let mut targets = BTreeSet::new();
        loop {
            let before = targets.len();
            let seed: Vec<GlobTarget> = targets.iter().cloned().collect();
            for glob in &globs {
                if glob.is_empty() {
                    continue;
                }
                let resolved = self.resolve_path(module, glob, Some(&seed), state)?;
                for path in resolved.into_keys() {
                    if let Some(target) = self.classify_glob_target(&path) {
                        targets.insert(target);
                    }
                }
            }
            if targets.len() == before {
                break;
            }
        }
        state.active_glob_modules.remove(module);
        let result: Vec<GlobTarget> = targets.into_iter().collect();
        if !had_outer || state.skips == skips_before {
            self.direct_globs.insert(module.to_owned(), result.clone());
        }
        Ok(result)
    }

    fn resolve_path(
        &mut self,
        module: &str,
        path: &str,
        seed_globs: Option<&[GlobTarget]>,
        state: &mut ResolveState,
    ) -> Result<BTreeMap<String, bool>, String> {
        if let Some(rest) = path.strip_prefix("::") {
            let parts: Vec<_> = rest.split("::").collect();
            if !self.roots.contains_key(parts[0]) {
                return Ok(BTreeMap::new());
            }
            self.load(parts[0])?;
            return self.step_tail(parts[0], false, &parts[1..], state);
        }
        let parts: Vec<_> = path.split("::").collect();
        let first = parts[0];
        let tail = &parts[1..];
        let krate = module.split("::").next().expect("crate");
        self.load(krate)?;
        match first {
            "crate" => return self.step_tail(krate, false, tail, state),
            "self" => return self.step_tail(module, false, tail, state),
            "super" => {
                return match module.rsplit_once("::") {
                    Some((parent, _)) => self.step_tail(parent, false, tail, state),
                    None => Ok(BTreeMap::new()),
                };
            }
            "std" | "core" | "alloc" => {
                return Ok(BTreeMap::from([(path.to_owned(), false)]));
            }
            _ if is_foreign_prefix(path) => {
                return Ok(BTreeMap::from([(path.to_owned(), false)]));
            }
            _ => {}
        }
        if let Some(heads) = self.resolve_direct_in_module(module, first, state)? {
            return self.step_heads(heads, tail, state);
        }
        if self.roots.contains_key(first) {
            self.load(first)?;
            return self.step_tail(first, false, tail, state);
        }
        let glob_heads = self.resolve_via_globs(module, first, seed_globs, state)?;
        let found = self.step_heads(glob_heads, tail, state)?;
        if !found.is_empty() {
            return Ok(found);
        }
        if module != krate {
            return self.resolve_path(krate, path, None, state);
        }
        Ok(found)
    }

    fn step_heads(
        &mut self,
        heads: BTreeMap<String, bool>,
        tail: &[&str],
        state: &mut ResolveState,
    ) -> Result<BTreeMap<String, bool>, String> {
        if tail.is_empty() {
            return Ok(heads);
        }
        let mut found = BTreeMap::new();
        for (head, head_imported) in heads {
            for (resolved, tail_imported) in self.step_tail(&head, head_imported, tail, state)? {
                found
                    .entry(resolved)
                    .and_modify(|flag| *flag |= tail_imported)
                    .or_insert(tail_imported);
            }
        }
        Ok(found)
    }

    fn resolve_direct_in_module(
        &mut self,
        module: &str,
        ident: &str,
        state: &mut ResolveState,
    ) -> Result<Option<BTreeMap<String, bool>>, String> {
        if self
            .scopes
            .get(module)
            .is_some_and(|scope| scope.names.contains(ident))
        {
            return Ok(Some(BTreeMap::from([(
                format!("{module}::{ident}"),
                false,
            )])));
        }
        let imports = self
            .scopes
            .get(module)
            .and_then(|scope| scope.imports.get(ident))
            .cloned();
        if let Some(imports) = imports {
            let depth_key = (module.to_owned(), ident.to_owned());
            let depth = state
                .active_ident_depth
                .get(&depth_key)
                .copied()
                .unwrap_or(0);
            if depth >= 2 {
                state.skips += 1;
                return Ok(Some(BTreeMap::new()));
            }
            *state
                .active_ident_depth
                .entry(depth_key.clone())
                .or_default() += 1;
            let mut found = BTreeMap::new();
            let mut skipped_active = false;
            for (index, import) in imports.into_iter().enumerate() {
                let edge = (module.to_owned(), ident.to_owned(), index);
                if !state.active_imports.insert(edge.clone()) {
                    skipped_active = true;
                    state.skips += 1;
                    continue;
                }
                let resolved = self.resolve_path(module, &import, None, state);
                state.active_imports.remove(&edge);
                for (path, _) in resolved? {
                    found.insert(path, true);
                }
            }
            let entry = state.active_ident_depth.get_mut(&depth_key).expect("depth");
            *entry -= 1;
            if *entry == 0 {
                state.active_ident_depth.remove(&depth_key);
            }
            if skipped_active && found.is_empty() {
                return Ok(None);
            }
            return Ok(Some(found));
        }
        Ok(None)
    }

    fn resolve_via_globs(
        &mut self,
        module: &str,
        ident: &str,
        seed_globs: Option<&[GlobTarget]>,
        state: &mut ResolveState,
    ) -> Result<BTreeMap<String, bool>, String> {
        let initial_globs = match seed_globs {
            Some(seed) => seed.to_vec(),
            None => self.direct_globs(module, state)?,
        };
        let mut found = BTreeMap::new();
        let mut visited = BTreeSet::from([module.to_owned()]);
        let mut queue = VecDeque::from(initial_globs);
        while let Some(target) = queue.pop_front() {
            match target {
                GlobTarget::Module(target_mod) => {
                    if !visited.insert(target_mod.clone()) {
                        continue;
                    }
                    if let Some(hit) = self.resolve_direct_in_module(&target_mod, ident, state)? {
                        for (path, _) in hit {
                            found.insert(path, true);
                        }
                    } else {
                        for next in self.direct_globs(&target_mod, state)? {
                            queue.push_back(next);
                        }
                    }
                }
                GlobTarget::Definition(def) => {
                    found.insert(format!("{def}::{ident}"), true);
                }
                GlobTarget::Std(prefix) => {
                    found.insert(format!("{prefix}::{ident}"), true);
                }
                GlobTarget::ForeignPrefix(prefix) => {
                    let candidate = format!("{prefix}::{ident}");
                    if is_foreign_prefix(&candidate) {
                        found.insert(candidate, true);
                    }
                }
            }
        }
        Ok(found)
    }

    fn step_tail(
        &mut self,
        base: &str,
        base_imported: bool,
        tail: &[&str],
        state: &mut ResolveState,
    ) -> Result<BTreeMap<String, bool>, String> {
        let Some((&first, rest)) = tail.split_first() else {
            return Ok(BTreeMap::from([(base.to_owned(), base_imported)]));
        };
        if is_std_path(base) {
            return Ok(BTreeMap::from([(
                format!("{base}::{}", tail.join("::")),
                base_imported,
            )]));
        }
        if self.scopes.contains_key(base) {
            let stepped = match first {
                "self" => BTreeMap::from([(base.to_owned(), false)]),
                "super" => match base.rsplit_once("::") {
                    Some((parent, _)) => BTreeMap::from([(parent.to_owned(), false)]),
                    None => BTreeMap::new(),
                },
                _ => match self.resolve_direct_in_module(base, first, state)? {
                    Some(direct) => direct,
                    None => self.resolve_via_globs(base, first, None, state)?,
                },
            };
            let mut found = BTreeMap::new();
            for (target, step_imported) in stepped {
                let imported = base_imported || step_imported;
                for (resolved, tail_imported) in self.step_tail(&target, imported, rest, state)? {
                    found
                        .entry(resolved)
                        .and_modify(|flag| *flag |= tail_imported)
                        .or_insert(tail_imported);
                }
            }
            return Ok(found);
        }
        if self.definitions.contains_key(base) {
            return Ok(BTreeMap::from([(
                format!("{base}::{}", tail.join("::")),
                base_imported,
            )]));
        }
        if is_foreign_prefix(base) {
            let candidate = format!("{base}::{}", tail.join("::"));
            if is_foreign_prefix(&candidate) {
                return Ok(BTreeMap::from([(candidate, base_imported)]));
            }
        }
        Ok(BTreeMap::new())
    }
}

/// Whether staging makes an import of `module` public, `cfg` being the conditions of the module's
/// enclosing declarations. The patch crate's mirror reads the same answer to tell which bindings the
/// prebuilt crate exposes.
///
/// - A game module's restricted import, such as `pub(super) use lower::Item;` left where an item
///   moved to a lower crate: the game's code reaches the item through it, and so do a mixin's copy
///   of that code and the patch crate's repeated imports, so it is widened with the game's own
///   items. (An import of a game macro stays as written; `Pass::item` checks that.)
/// - A lower crate's import under one of its own Cargo features: the patch crate is built with the
///   game's features, so its mirror reaches the binding the prebuilt crate chose through the
///   module's glob, which needs the import public.
pub(crate) fn widens_import(
    layout: SourceLayout,
    module: &str,
    cfg: &[String],
    value: &syn::ItemUse,
) -> bool {
    !test_only(&value.attrs)
        && if layout.owns(module) {
            matches!(value.vis, Visibility::Restricted(_))
        } else {
            cfg.iter()
                .cloned()
                .chain(conditions(&value.attrs))
                .any(|condition| crate::patch::names_feature_text(&condition))
        }
}

/// The names a `use` tree imports, before any rename: what each binding refers to.
fn use_names(tree: &syn::UseTree) -> Vec<String> {
    match tree {
        syn::UseTree::Path(path) => use_names(&path.tree),
        syn::UseTree::Name(name) => vec![name.ident.to_string()],
        syn::UseTree::Rename(rename) => vec![rename.ident.to_string()],
        syn::UseTree::Glob(_) => Vec::new(),
        syn::UseTree::Group(group) => group.items.iter().flat_map(use_names).collect(),
    }
}

fn owner(ty: &syn::Type) -> String {
    struct EraseLifetimes;
    impl syn::visit_mut::VisitMut for EraseLifetimes {
        fn visit_lifetime_mut(&mut self, lifetime: &mut syn::Lifetime) {
            *lifetime = syn::Lifetime::new("'_", lifetime.span());
        }
    }
    let mut ty = ty.clone();
    syn::visit_mut::VisitMut::visit_type_mut(&mut EraseLifetimes, &mut ty);
    ty.to_token_stream().to_string().replace(' ', "")
}

fn type_path(module: &str, ident: &syn::Ident, generics: &syn::Generics) -> String {
    let (_, arguments, _) = generics.split_for_impl();
    let ty: syn::Type = syn::parse_quote!(#ident #arguments);
    format!("{module}::{}", owner(&ty))
}

/// Items at one physical origin in a logical module, with the gates on that contribution.
struct SourceItems {
    file: usize,
    cfg: Vec<String>,
    items: Vec<Item>,
    include_scope: IncludeScope,
}

impl SourceItems {
    fn scoped_items(&self) -> impl Iterator<Item = (&Item, IncludeScope)> {
        let mut cursor = self.include_scope.with_imports(&self.items);
        self.items
            .iter()
            .map(move |item| (item, cursor.before(item)))
    }
}

enum LowerItem<'a> {
    Declaration,
    Scope,
    TraitMethod(&'a str),
    TraitOwner,
    TraitDeclaration,
}

impl Pass {
    fn load(&mut self, path: &Path) -> Result<usize, String> {
        let physical = path
            .canonicalize()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        self.load_physical(&physical)
    }

    // All spellings of the same source file share one edit map.
    fn load_physical(&mut self, path: &Path) -> Result<usize, String> {
        if let Some(index) = self.sources.iter().position(|source| source.path == path) {
            if !self.selective_lower && self.selectively_loaded.remove(&index) {
                self.widen_loaded_types(index);
            }
            return Ok(index);
        }
        if let Some(root) = &self.root
            && !path.starts_with(root)
        {
            return Err(format!(
                "{}: outside the source at {}",
                path.display(),
                root.display()
            ));
        }
        let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        // The host forwarders are widened as written into the copy: spans address the expanded text.
        let text = crate::game_modules::expand(&self.source_root, path, &text)?;
        let parsed = syn::parse_file(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        let lines = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        let index = self.sources.len();
        self.sources.push(Source {
            path: path.to_owned(),
            text,
            parsed,
            lines,
            edits: BTreeMap::new(),
            annotations: BTreeMap::new(),
        });
        if self.selective_lower {
            self.selectively_loaded.insert(index);
        } else {
            self.widen_loaded_types(index);
        }
        Ok(index)
    }

    fn widen_loaded_types(&mut self, index: usize) {
        // A loaded staging unit may have widened fields or methods whose signatures
        // were not catalogued (layout-only traversal). Give its concrete type declarations the
        // same visibility, independently of whether their layouts can cross the ABI.
        // Macro-generated declarations need the equivalent rule on expansion tokens.
        fn declarations(source: &mut Source, tokens: proc_macro2::TokenStream) {
            use proc_macro2::TokenTree;
            let tokens: Vec<_> = tokens.into_iter().collect();
            for (index, token) in tokens.iter().enumerate() {
                if let TokenTree::Group(group) = token {
                    declarations(source, group.stream());
                }
                if let TokenTree::Ident(keyword) = token
                    && matches!(
                        keyword.to_string().as_str(),
                        "struct" | "enum" | "trait" | "union"
                    )
                    && matches!(tokens.get(index + 1), Some(TokenTree::Ident(_)))
                    && !matches!(index.checked_sub(1).and_then(|i| tokens.get(i)), Some(TokenTree::Ident(previous)) if previous == "pub")
                {
                    let visibility = if index >= 2
                        && matches!(&tokens[index - 2], TokenTree::Ident(previous) if previous == "pub")
                        && matches!(&tokens[index - 1], TokenTree::Group(_))
                    {
                        syn::parse2(tokens[index - 2..index].iter().cloned().collect())
                            .expect("restricted macro visibility")
                    } else {
                        Visibility::Inherited
                    };
                    // `$vis struct` is unsupported: inserting `pub` here would produce `$vis pub struct`.
                    source.public(&visibility, keyword.span(), "macro type");
                }
            }
        }
        struct StagedTypes<'a>(&'a mut Source);
        impl<'ast> syn::visit::Visit<'ast> for StagedTypes<'_> {
            fn visit_block(&mut self, _: &'ast syn::Block) {}
            fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
                if !test_only(&item.attrs) {
                    syn::visit::visit_item_mod(self, item);
                }
            }
            fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
                if test_only(&item.attrs) {
                    return;
                }
                self.0.public(&item.vis, item.struct_token.span(), "struct");
            }
            fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
                if test_only(&item.attrs) {
                    return;
                }
                self.0.public(&item.vis, item.enum_token.span(), "enum");
            }
            fn visit_item_union(&mut self, item: &'ast syn::ItemUnion) {
                if test_only(&item.attrs) {
                    return;
                }
                self.0.public(&item.vis, item.union_token.span(), "union");
            }
            fn visit_item_trait(&mut self, item: &'ast syn::ItemTrait) {
                if test_only(&item.attrs) {
                    return;
                }
                // `unsafe trait` is unsupported: keyword insertion would produce `unsafe pub trait`, not `pub unsafe trait`.
                self.0.public(&item.vis, item.trait_token.span(), "trait");
            }
            fn visit_item_macro(&mut self, item: &'ast syn::ItemMacro) {
                if item.mac.path.is_ident("macro_rules") {
                    let tokens: Vec<_> = item.mac.tokens.clone().into_iter().collect();
                    for window in tokens.windows(3) {
                        if matches!(&window[0], proc_macro2::TokenTree::Punct(p) if p.as_char() == '=')
                            && matches!(&window[1], proc_macro2::TokenTree::Punct(p) if p.as_char() == '>')
                            && let proc_macro2::TokenTree::Group(group) = &window[2]
                        {
                            declarations(self.0, group.stream());
                        }
                    }
                }
            }
        }
        let parsed = self.sources[index].parsed.clone();
        if !test_only(&parsed.attrs) {
            syn::visit::Visit::visit_file(&mut StagedTypes(&mut self.sources[index]), &parsed);
        }
    }

    fn entry(
        &mut self,
        module: &str,
        path: &str,
        kind: &'static str,
        attrs: &[syn::Attribute],
        tokens: impl ToTokens,
        uses: TypeUses,
    ) {
        if self.reaching {
            return;
        }
        let cfg = configuration(&self.cfg, attrs);
        let signature = tokens.to_token_stream().to_string();
        let hash = signature_hash(&signature);
        let key = (path.to_owned(), kind, cfg.clone());
        self.uses.insert(key.clone(), (module.to_owned(), uses));
        self.entries.insert(
            key,
            Internal {
                path: path.to_owned(),
                kind,
                cfg,
                signature,
                hash,
                shape_only: false,
                opaque_reason: None,
                refs: BTreeMap::new(),
            },
        );
    }

    fn fields(
        &mut self,
        file: usize,
        module: &str,
        path: &str,
        fields: &Fields,
        generics: &syn::Generics,
        widen: bool,
    ) {
        for (index, field) in fields.iter().enumerate() {
            if test_only(&field.attrs) {
                continue;
            }
            let name = field
                .ident
                .as_ref()
                .map_or_else(|| index.to_string(), ToString::to_string);
            if widen {
                let start = field
                    .ident
                    .as_ref()
                    .map_or_else(|| field.ty.span(), |ident| ident.span());
                self.sources[file].public(&field.vis, start, "field");
            }
            if self.discovery {
                self.sources[file].annotate(
                    &field.attrs,
                    field.span(),
                    "field",
                    &format!("{path}::{name}"),
                );
            }
            let mut uses = TypeUses::default();
            uses.parameters
                .extend(generics.type_params().map(|param| param.ident.to_string()));
            uses.visit_type(&field.ty);
            self.entry(
                module,
                &format!("{path}::{name}"),
                "field",
                &field.attrs,
                &field.ty,
                uses,
            );
        }
    }

    /// A member of `block`: its fingerprint includes the `impl`'s generics and bounds, which decide
    /// who may call it as much as its own signature does.
    fn member(
        &mut self,
        file: usize,
        module: &str,
        path: &str,
        block: &syn::ItemImpl,
        item: &ImplItem,
    ) {
        let (impl_generics, self_ty) = (&block.generics, &block.self_ty);
        let where_clause = &impl_generics.where_clause;
        let mut uses = TypeUses::default();
        uses.visit_generics(impl_generics);
        uses.visit_type(self_ty);
        uses.visit_impl_item(item);
        match item {
            ImplItem::Fn(method) if !test_only(&method.attrs) => {
                if self.discovery {
                    self.sources[file].annotate(
                        &method.attrs,
                        method.span(),
                        "method",
                        &format!("{path}::{}", method.sig.ident),
                    );
                }
                self.sources[file].public(&method.vis, method.sig.span(), "method");
                let sig = &method.sig;
                self.entry(
                    module,
                    &format!("{path}::{}", method.sig.ident),
                    "method",
                    &method.attrs,
                    quote!(impl #impl_generics #self_ty #where_clause { #sig }),
                    uses,
                );
            }
            ImplItem::Const(value) if !test_only(&value.attrs) => {
                if self.discovery {
                    self.sources[file].annotate(
                        &value.attrs,
                        value.span(),
                        "const",
                        &format!("{path}::{}", value.ident),
                    );
                }
                self.sources[file].public(&value.vis, value.const_token.span(), "const");
                let (ident, generics, ty) = (&value.ident, &value.generics, &value.ty);
                self.entry(
                    module,
                    &format!("{path}::{ident}"),
                    "const",
                    &value.attrs,
                    quote!(impl #impl_generics #self_ty #where_clause { const #ident #generics: #ty }),
                    uses,
                );
            }
            ImplItem::Type(value) if !test_only(&value.attrs) => {
                if self.discovery {
                    self.sources[file].annotate(
                        &value.attrs,
                        value.span(),
                        "type",
                        &format!("{path}::{}", value.ident),
                    );
                }
                self.sources[file].public(&value.vis, value.type_token.span(), "type");
                let (ident, generics, ty) = (&value.ident, &value.generics, &value.ty);
                self.entry(
                    module,
                    &format!("{path}::{ident}"),
                    "type",
                    &value.attrs,
                    quote!(impl #impl_generics #self_ty #where_clause { type #ident #generics = #ty; }),
                    uses,
                );
            }
            _ => {}
        }
    }

    // Does not visit expressions or blocks: local items, macros, uses and trait impls stay intact.
    fn items(&mut self, file: usize, module: &str, items: &[Item], include_scope: IncludeScope) {
        let mut cursor = include_scope.with_imports(items);
        for item in items {
            self.item(file, module, item, Some(cursor.before(item)));
        }
    }

    fn item(
        &mut self,
        file: usize,
        module: &str,
        item: &Item,
        include_scope: Option<IncludeScope>,
    ) {
        macro_rules! expose {
            ($value:expr, $kind:literal, $start:expr, $signature:expr) => {{
                let value = $value;
                if test_only(&value.attrs) {
                    return;
                }
                let path = format!("{module}::{}", value.ident);
                if self.discovery {
                    self.sources[file].annotate(&value.attrs, value.span(), $kind, &path);
                }
                self.sources[file].public(&value.vis, $start, $kind);
                self.entry(
                    module,
                    &path,
                    $kind,
                    &value.attrs,
                    $signature,
                    TypeUses::item(item),
                );
                path
            }};
        }
        match item {
            Item::Fn(value) if !test_only(&value.attrs) => {
                if self.discovery {
                    self.sources[file].annotate(
                        &value.attrs,
                        value.span(),
                        "fn",
                        &format!("{module}::{}", value.sig.ident),
                    );
                }
                self.sources[file].public(&value.vis, value.sig.span(), "fn");
                self.entry(
                    module,
                    &format!("{module}::{}", value.sig.ident),
                    "fn",
                    &value.attrs,
                    &value.sig,
                    TypeUses::item(item),
                );
            }
            Item::Struct(value) => {
                let (ident, generics) = (&value.ident, &value.generics);
                let signature = shape_signature(item).expect("a struct");
                expose!(value, "struct", value.struct_token.span(), signature);
                if include_scope.is_some() || self.reaching {
                    self.fields(
                        file,
                        module,
                        &type_path(module, ident, generics),
                        &value.fields,
                        &value.generics,
                        true,
                    );
                }
            }
            Item::Union(value) => {
                let (ident, generics) = (&value.ident, &value.generics);
                let mut signature = value.clone();
                signature.attrs.clear();
                signature.vis = Visibility::Inherited;
                let Fields::Named(fields) = clean_fields(&Fields::Named(signature.fields)) else {
                    unreachable!()
                };
                signature.fields = fields;
                expose!(value, "struct", value.union_token.span(), signature);
                if include_scope.is_some() || self.reaching {
                    self.fields(
                        file,
                        module,
                        &type_path(module, ident, generics),
                        &Fields::Named(value.fields.clone()),
                        &value.generics,
                        true,
                    );
                }
            }
            Item::Enum(value) => {
                let signature = shape_signature(item).expect("an enum");
                let path = expose!(value, "enum", value.enum_token.span(), signature);
                if include_scope.is_some() {
                    for variant in &value.variants {
                        if !test_only(&variant.attrs) {
                            self.fields(
                                file,
                                module,
                                &format!("{path}::{}", variant.ident),
                                &variant.fields,
                                &value.generics,
                                false,
                            );
                        }
                    }
                }
            }
            Item::Const(value) if value.ident != "_" => {
                let (ident, generics, ty) = (&value.ident, &value.generics, &value.ty);
                expose!(
                    value,
                    "const",
                    value.const_token.span(),
                    quote!(const #ident #generics: #ty)
                );
            }
            Item::Static(value) => {
                let (ident, mutability, ty) = (&value.ident, &value.mutability, &value.ty);
                expose!(
                    value,
                    "static",
                    value.static_token.span(),
                    quote!(static #mutability #ident: #ty)
                );
            }
            Item::Type(value) => {
                let mut signature = value.clone();
                signature.attrs.clear();
                signature.vis = Visibility::Inherited;
                expose!(value, "type", value.type_token.span(), signature);
            }
            Item::Trait(value) => {
                let signature = trait_signature(value);
                expose!(value, "trait", value.trait_token.span(), signature);
            }
            Item::Mod(value) => {
                let ident = &value.ident;
                let path = expose!(value, "mod", value.mod_token.span(), quote!(mod #ident));
                if let Some(include_scope) = include_scope
                    && let Some((_, items)) = &value.content
                {
                    let outer = self.cfg.clone();
                    let mut cfg = outer.clone();
                    cfg.extend(conditions(&value.attrs));
                    let child = SourceItems {
                        file,
                        cfg,
                        items: items.clone(),
                        include_scope: include_scope.child(),
                    };
                    // A lower-crate pass widens the inline module's fragments in their own
                    // files, under the module's gates, as for the module's own items.
                    let scope = if self.root.is_some() {
                        self.lower_scope(child).unwrap_or_else(|error| {
                            self.scope_error.get_or_insert(error);
                            Vec::new()
                        })
                    } else {
                        vec![child]
                    };
                    for unit in scope {
                        self.cfg = unit.cfg;
                        self.items(unit.file, &path, &unit.items, unit.include_scope);
                    }
                    self.cfg = outer;
                }
            }
            // An import `widens_import` names is widened with the game's own items.
            Item::Use(value)
                if widens_import(self.layout, module, &self.cfg, value)
                    && (!self.layout.owns(module)
                        || !use_names(&value.tree).iter().any(|name| {
                            self.game_macros
                                .get(module.split("::").next().unwrap_or_default())
                                .is_some_and(|macros| macros.contains(name))
                        })) =>
            {
                self.sources[file].public(&value.vis, value.use_token.span(), "use");
            }
            Item::Impl(value)
                if include_scope.is_some()
                    && value.trait_.is_none()
                    && !test_only(&value.attrs) =>
            {
                let path = format!("{module}::{}", owner(&value.self_ty));
                let outer = self.cfg.len();
                self.cfg.extend(conditions(&value.attrs));
                for member in &value.items {
                    self.member(file, module, &path, value, member);
                }
                self.cfg.truncate(outer);
            }
            _ => {}
        }
    }

    /// Read the files supplying items to a single lower-crate scope. Keep their spans separate:
    /// edits to a declaration must go to its own fragment, not to the file spelling `include!`.
    fn lower_scope(&mut self, initial: SourceItems) -> Result<Vec<SourceItems>, String> {
        let physical = self.sources[initial.file].path.clone();
        let mut scope = Vec::new();
        let mut pending = vec![(initial, vec![physical])];
        while let Some((unit, ancestors)) = pending.pop() {
            let includes: Vec<_> = unit
                .scoped_items()
                .filter_map(|(item, scope)| {
                    literal_include(item, scope.shadowed())
                        .map(|(path, attrs)| (path, attrs, scope))
                })
                .collect();
            for (relative, attrs, include_scope) in includes.into_iter().rev() {
                if test_only(attrs) {
                    continue;
                }
                let mut cfg = unit.cfg.clone();
                cfg.extend(conditions(attrs));
                // A fragment no build compiles under its gates is never opened.
                if !may_compile(&cfg, false) {
                    continue;
                }
                let from = &self.sources[unit.file].path;
                let path = from.parent().expect("source parent").join(relative.value());
                let physical = path
                    .canonicalize()
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                if ancestors.contains(&physical) {
                    return Err(format!("{}: source inclusion cycle", path.display()));
                }
                let file = self.load_physical(&physical)?;
                let parsed = &self.sources[file].parsed;
                if test_only(&parsed.attrs) {
                    continue;
                }
                cfg.extend(conditions(&parsed.attrs));
                let mut chain = ancestors.clone();
                chain.push(physical);
                pending.push((
                    SourceItems {
                        file,
                        cfg,
                        items: parsed.items.clone(),
                        include_scope,
                    },
                    chain,
                ));
            }
            scope.push(unit);
        }
        Ok(scope)
    }

    fn lower(&mut self, root: &Path, path: &str, whole_module: bool) -> Result<(), String> {
        let selected = if whole_module {
            LowerItem::Scope
        } else {
            LowerItem::Declaration
        };
        self.lower_item(root, path, selected)
    }

    fn lower_item(
        &mut self,
        root: &Path,
        path: &str,
        selected: LowerItem<'_>,
    ) -> Result<(), String> {
        self.selective_lower = !matches!(selected, LowerItem::Scope | LowerItem::Declaration);
        let result = self.lower_path(root, path, selected);
        self.selective_lower = false;
        result
    }

    fn lower_path(
        &mut self,
        root: &Path,
        path: &str,
        selected: LowerItem<'_>,
    ) -> Result<(), String> {
        self.cfg.clear();
        let whole_module = matches!(selected, LowerItem::Scope | LowerItem::TraitMethod(_));
        let trait_name = match selected {
            LowerItem::TraitMethod(name) => Some(name),
            _ => None,
        };
        let owner_fields = matches!(selected, LowerItem::TraitOwner);
        let parsed: syn::Path = syn::parse_str(path).map_err(|e| format!("invalid path: {e}"))?;
        let mut segments = parsed.segments.iter();
        let crate_name = segments.next().ok_or("empty path")?.ident.to_string();
        let (_, lib) = crate::source::crate_root(root, &crate_name)?;
        self.root = Some(
            root.canonicalize()
                .map_err(|e| format!("{}: {e}", root.display()))?,
        );
        let file = self.load(&lib)?;
        let mut dir = lib.parent().expect("source parent").to_owned();
        let mut initial = SourceItems {
            file,
            cfg: conditions(&self.sources[file].parsed.attrs),
            items: self.sources[file].parsed.items.clone(),
            include_scope: IncludeScope::default(),
        };
        let mut module = crate_name;
        let segments: Vec<_> = segments.collect();
        for (index, segment) in segments.iter().enumerate() {
            let ident = &segment.ident;
            fn child_module<'a>(item: &'a Item, ident: &syn::Ident) -> Option<&'a syn::ItemMod> {
                match item {
                    Item::Mod(value) if value.ident == *ident && !test_only(&value.attrs) => {
                        Some(value)
                    }
                    _ => None,
                }
            }
            // An ordinary declaration already identifies the child scope; don't stage unrelated
            // sibling fragments just to find it.
            let scope = if initial
                .items
                .iter()
                .any(|item| child_module(item, ident).is_some())
            {
                vec![initial]
            } else {
                self.lower_scope(initial)?
            };
            let items = || {
                scope
                    .iter()
                    .flat_map(|unit| unit.items.iter().map(move |item| (unit, item)))
            };
            let child = scope.iter().find_map(|unit| {
                unit.scoped_items().find_map(|(item, scope)| {
                    child_module(item, ident).map(|child| (unit, child, scope.child()))
                })
            });
            if let Some((unit, child, include_scope)) = child {
                self.cfg.clone_from(&unit.cfg);
                self.item(unit.file, &module, &Item::Mod(child.clone()), None);
                module = format!("{module}::{ident}");
                if index + 1 == segments.len() {
                    return Ok(());
                }
                let mut cfg = unit.cfg.clone();
                cfg.extend(conditions(&child.attrs));
                if let Some((_, inner)) = &child.content {
                    initial = SourceItems {
                        file: unit.file,
                        cfg,
                        items: inner.clone(),
                        include_scope,
                    };
                    dir = dir.join(ident.to_string());
                } else {
                    let explicit = child.attrs.iter().find_map(|attr| match &attr.meta {
                        syn::Meta::NameValue(value) if attr.path().is_ident("path") => {
                            match &value.value {
                                syn::Expr::Lit(syn::ExprLit {
                                    lit: syn::Lit::Str(path),
                                    ..
                                }) => Some(path.value()),
                                _ => None,
                            }
                        }
                        _ => None,
                    });
                    let child_path = if let Some(relative) = explicit {
                        self.sources[unit.file]
                            .path
                            .parent()
                            .expect("source parent")
                            .join(relative)
                    } else if dir.join(format!("{ident}.rs")).is_file() {
                        dir.join(format!("{ident}.rs"))
                    } else {
                        dir.join(ident.to_string()).join("mod.rs")
                    };
                    dir = if child_path.file_name().is_some_and(|name| name == "mod.rs") {
                        child_path.parent().expect("source parent").to_owned()
                    } else {
                        child_path.with_extension("")
                    };
                    let file = self.load(&child_path)?;
                    cfg.extend(conditions(&self.sources[file].parsed.attrs));
                    initial = SourceItems {
                        file,
                        cfg,
                        items: self.sources[file].parsed.items.clone(),
                        include_scope,
                    };
                }
                continue;
            }
            let rest = &segments[index..];
            if rest.len() == 1 {
                let (unit, selected) = items()
                    .filter(|(_, item)| match selected {
                        LowerItem::TraitOwner => {
                            matches!(item, Item::Struct(_) | Item::Enum(_) | Item::Union(_))
                        }
                        LowerItem::TraitDeclaration => matches!(item, Item::Trait(_)),
                        _ => true,
                    })
                    .find(|(_, item)| match item {
                        Item::Fn(value) => value.sig.ident == *ident && !test_only(&value.attrs),
                        Item::Struct(value) => value.ident == *ident && !test_only(&value.attrs),
                        Item::Enum(value) => value.ident == *ident && !test_only(&value.attrs),
                        Item::Union(value) => value.ident == *ident && !test_only(&value.attrs),
                        Item::Const(value) => value.ident == *ident && !test_only(&value.attrs),
                        Item::Static(value) => value.ident == *ident && !test_only(&value.attrs),
                        Item::Type(value) => value.ident == *ident && !test_only(&value.attrs),
                        Item::Trait(value) => value.ident == *ident && !test_only(&value.attrs),
                        _ => false,
                    })
                    .ok_or("item not found")?;
                if whole_module {
                    for unit in &scope {
                        self.cfg.clone_from(&unit.cfg);
                        self.items(unit.file, &module, &unit.items, unit.include_scope);
                    }
                    if let Some(error) = self.scope_error.take() {
                        return Err(error);
                    }
                } else {
                    self.cfg.clone_from(&unit.cfg);
                    let include_scope = owner_fields.then_some(unit.include_scope);
                    self.item(unit.file, &module, selected, include_scope);
                }
                return Ok(());
            }
            if rest.len() == 2 {
                let member_name = &rest[1].ident;
                let mut found = false;
                for (unit, item) in items() {
                    if let Item::Impl(block) = item
                        && block
                            .trait_
                            .as_ref()
                            .and_then(|(_, path, _)| path.segments.last())
                            .map(|segment| segment.ident.to_string())
                            .as_deref()
                            == trait_name
                        && !test_only(&block.attrs)
                        && let syn::Type::Path(ty) = &*block.self_ty
                        && ty
                            .path
                            .segments
                            .last()
                            .is_some_and(|part| part.ident == *ident)
                    {
                        self.cfg.clone_from(&unit.cfg);
                        self.cfg.extend(conditions(&block.attrs));
                        for member in &block.items {
                            let matches = match member {
                                ImplItem::Fn(value) => {
                                    value.sig.ident == *member_name && !test_only(&value.attrs)
                                }
                                ImplItem::Const(value) => {
                                    value.ident == *member_name && !test_only(&value.attrs)
                                }
                                ImplItem::Type(value) => {
                                    value.ident == *member_name && !test_only(&value.attrs)
                                }
                                _ => false,
                            };
                            if matches {
                                if trait_name.is_some() {
                                    found = true;
                                    continue;
                                }
                                self.member(
                                    unit.file,
                                    &module,
                                    &format!("{module}::{}", owner(&block.self_ty)),
                                    block,
                                    member,
                                );
                                found = true;
                            }
                        }
                    }
                }
                if found {
                    if whole_module {
                        for unit in &scope {
                            self.cfg.clone_from(&unit.cfg);
                            self.items(unit.file, &module, &unit.items, unit.include_scope);
                        }
                        if let Some(error) = self.scope_error.take() {
                            return Err(error);
                        }
                    }
                    for (unit, item) in items() {
                        if matches!(item, Item::Struct(value) if value.ident == *ident)
                            || matches!(item, Item::Enum(value) if value.ident == *ident)
                            || matches!(item, Item::Union(value) if value.ident == *ident)
                        {
                            self.cfg.clone_from(&unit.cfg);
                            self.item(unit.file, &module, item, None);
                        }
                    }
                    return Ok(());
                }
            }
            return Err("item not found".into());
        }
        Err("path names a crate, not an item".into())
    }

    fn shapes(&mut self, root: &Path) -> Result<(), String> {
        let mut shapes = Shapes::new(root)?;
        let mut aliases = BTreeSet::new();
        while let Some((key, (module, uses))) = self.uses.pop_first() {
            for written in uses.paths {
                if uses
                    .parameters
                    .contains(written.split("::").next().expect("type path"))
                    || written == "Self"
                {
                    continue;
                }
                let resolved = shapes.resolve(&module, &written)?;
                let unique = resolved.len() == 1;
                for (path, imported) in resolved {
                    if imported
                        && unique
                        && let Some(entry) = self.entries.get_mut(&key)
                    {
                        entry.refs.insert(written.clone(), path.clone());
                    }
                    let Some(definitions) = shapes.definitions.get(&path).cloned() else {
                        continue;
                    };
                    for definition in definitions {
                        let (kind, attrs) = match &definition.item {
                            Item::Struct(value) => ("struct", &value.attrs),
                            Item::Enum(value) => ("enum", &value.attrs),
                            Item::Type(value) => ("type", &value.attrs),
                            Item::Trait(value) => ("trait", &value.attrs),
                            _ => unreachable!("type definition"),
                        };
                        let cfg = configuration(&definition.cfg, attrs);
                        let key = (path.clone(), kind, cfg);
                        if kind == "type" {
                            // Native source records expand local aliases rather than naming
                            // a private alias from another extension-impl module.
                            if !self.entries.contains_key(&key) {
                                self.cfg = definition.cfg.clone();
                                self.entry(
                                    &definition.module,
                                    &path,
                                    kind,
                                    attrs,
                                    shape_signature(&definition.item).expect("alias shape"),
                                    TypeUses::item(&definition.item),
                                );
                                self.entries
                                    .get_mut(&key)
                                    .expect("inserted alias")
                                    .shape_only = true;
                            }
                            if aliases.insert(key.clone()) {
                                self.uses.entry(key).or_insert_with(|| {
                                    (definition.module.clone(), TypeUses::item(&definition.item))
                                });
                            }
                        } else if !self.layout.owns(&path) && !self.entries.contains_key(&key) {
                            self.cfg = definition.cfg;
                            self.entry(
                                &definition.module,
                                &path,
                                kind,
                                attrs,
                                shape_signature(&definition.item).expect("shape"),
                                TypeUses::item(&definition.item),
                            );
                            self.entries
                                .get_mut(&key)
                                .expect("inserted shape")
                                .shape_only = true;
                        }
                    }
                }
            }
        }
        self.cfg.clear();
        // Each shape's module path, item and fields, public in the staged copy, so the
        // internals table at the game's root can walk it. The mod API's own types keep theirs.
        let reached: Vec<String> = self
            .entries
            .values()
            .filter(|entry| {
                matches!(entry.kind, "struct" | "enum")
                    && !self.layout.owns(&entry.path)
                    && !API_CRATES.contains(&entry.path.split("::").next().unwrap_or_default())
            })
            .map(|entry| entry.path.clone())
            .collect();
        let manifest = self.layout.runtime.package_path(root).join("Cargo.toml");
        let text = fs::read_to_string(&manifest).map_err(|e| e.to_string())?;
        let manifest: toml::Value = toml::from_str(&text).map_err(|e| e.to_string())?;
        // The table lives in the game crate. A transitive or optional dependency's name is
        // not available in every game build, even if an unconditional layout was discovered.
        let dependencies: BTreeSet<String> = manifest
            .get("dependencies")
            .and_then(toml::Value::as_table)
            .into_iter()
            .flatten()
            .filter(|(_, dep)| dep.get("optional").and_then(toml::Value::as_bool) != Some(true))
            .map(|(name, _)| name.replace('-', "_"))
            .collect();
        self.reaching = true;
        for path in reached {
            let krate = path.split("::").next().expect("shape path");
            let reason = if !dependencies.contains(krate) {
                Some("not an unconditional game dependency")
            } else if self.lower(root, &path, false).is_err() {
                // A declaration can be discovered through a re-export that lower() cannot
                // walk. Keep its metadata, but never emit code against an unproven layout.
                Some("shape module walk failed")
            } else {
                None
            };
            if let Some(reason) = reason {
                for entry in self.entries.values_mut().filter(|entry| entry.path == path) {
                    entry.opaque_reason = Some(reason);
                }
            }
        }
        self.reaching = false;
        Ok(())
    }

    fn finish(self) -> Result<Widened, String> {
        let mut widened = Widened {
            entries: self.entries.into_values().collect(),
            ..Widened::default()
        };
        for source in self.sources {
            if source.edits.is_empty() && source.annotations.is_empty() {
                continue;
            }
            for (_, kind) in source.edits.values() {
                *widened.changed.entry(*kind).or_default() += 1;
            }
            let path = source.path.clone();
            fs::write(&path, source.rendered()).map_err(|e| format!("{}: {e}", path.display()))?;
            widened.files += 1;
        }
        Ok(widened)
    }
}

/// Apply the same internals visibility edits to a build-generated game source unit.
pub(crate) fn widen_generated(path: &Path, text: String) -> Result<String, String> {
    let parsed = syn::parse_file(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let lines = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect();
    let mut pass = Pass::default();
    pass.sources.push(Source {
        path: path.to_owned(),
        text,
        lines,
        parsed: parsed.clone(),
        edits: BTreeMap::new(),
        annotations: BTreeMap::new(),
    });
    pass.items(
        0,
        &format!("{}::game", ENTRY_DOMAIN.key),
        &parsed.items,
        IncludeScope::default(),
    );
    Ok(pass.sources.remove(0).rendered())
}

/// Widen game internals and the declared lower-crate items in a staged source copy.
/// Fails before writing anything if a declaration in `internals.txt` cannot be resolved.
/// A marked replaceable lower-crate function is an internal too: its copy names declarations in
/// the same module, including those from literal source fragments.
pub fn widen(root: &Path) -> Result<Widened, String> {
    stage(root, SourceLayout::read(root)?, false)
}

/// Instrument a discovery-only source copy. Its catalog is identical to [`widen`]'s, but
/// compiler deprecation diagnostics identify each use by kind and catalog path.
/// Never use this copy for a normal build or a published prebuilt.
pub fn discover(root: &Path) -> Result<Widened, String> {
    stage(root, SourceLayout::read(root)?, true)
}

/// Read the same original signatures and reachable layouts as staging, without changing files.
/// Visibility edits are collected but never emitted, so build-time consumers can safely build
/// a crossing rule over the catalog in a normal source checkout.
pub fn catalog(root: &Path) -> Result<Vec<Internal>, String> {
    catalog_with_layout(root, SourceLayout::read(root)?)
}

fn catalog_with_layout(root: &Path, layout: SourceLayout) -> Result<Vec<Internal>, String> {
    let path = root.join("crates/sunrise-mod-api-gen/internals.txt");
    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(collect(root, layout, &[("internals.txt", text)], false)?
        .entries
        .into_values()
        .collect())
}

/// [`catalog`] with the listed foreign layouts (`winit::event_loop::ControlFlow`...), as
/// `internals.json` has them: what a crossing rule over the game reads.
pub fn rule_catalog(root: &Path) -> Result<Vec<Internal>, String> {
    rule_catalog_with_layout(root, SourceLayout::read(root)?)
}

pub(crate) fn rule_catalog_with_layout(
    root: &Path,
    layout: SourceLayout,
) -> Result<Vec<Internal>, String> {
    let mut entries = catalog_with_layout(root, layout)?;
    entries.extend(crate::crossing::foreign_internals(root)?);
    Ok(entries)
}

pub(crate) fn stage(root: &Path, layout: SourceLayout, discovery: bool) -> Result<Widened, String> {
    let path = root.join("crates/sunrise-mod-api-gen/internals.txt");
    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    collect(root, layout, &[("internals.txt", text)], discovery)?.finish()
}

/// [`widen`] with each list's file name and text, so an error names the file and line it came from.
#[cfg(test)]
fn widen_with(root: &Path, lists: &[(&str, String)]) -> Result<Widened, String> {
    collect(root, crate::LEGACY_LAYOUT, lists, false)?.finish()
}

fn collect(
    root: &Path,
    layout: SourceLayout,
    lists: &[(&str, String)],
    discovery: bool,
) -> Result<Pass, String> {
    let mut pass = Pass {
        layout,
        source_root: root.to_owned(),
        discovery,
        ..Pass::default()
    };
    let mut files = layout.files(root, false)?;
    if let Some(entry) = layout.entry {
        files.push(mod_source::modules::ModuleFile {
            module: format!("{}::entry", layout.runtime.key),
            path: layout.runtime.package_path(root).join(entry),
            cfg: Vec::new(),
            included: false,
        });
    }
    let sources = files;
    let mut files = Vec::new();
    for source in sources {
        let file = pass.load(&source.path)?;
        // Inline modules' macros too: `pub(crate) use` re-exports one from anywhere in the crate.
        fn macros(items: &[Item], out: &mut BTreeSet<String>) {
            for item in items {
                match item {
                    Item::Macro(value) if value.mac.path.is_ident("macro_rules") => {
                        out.extend(value.ident.as_ref().map(ToString::to_string));
                    }
                    Item::Mod(value) => {
                        if let Some((_, items)) = &value.content {
                            macros(items, out);
                        }
                    }
                    _ => {}
                }
            }
        }
        macros(
            &pass.sources[file].parsed.items,
            pass.game_macros
                .entry(
                    source
                        .module
                        .split("::")
                        .next()
                        .unwrap_or_default()
                        .to_owned(),
                )
                .or_default(),
        );
        files.push((file, source));
    }
    for (file, source) in files {
        pass.cfg = source.cfg;
        pass.items(
            file,
            &source.module,
            &pass.sources[file].parsed.items.clone(),
            IncludeScope::default(),
        );
    }
    pass.cfg.clear();
    for (name, list) in lists {
        for (line, declaration) in list.lines().enumerate() {
            let path = declaration.split('#').next().unwrap_or_default().trim();
            if !path.is_empty() {
                pass.lower(root, path, false)
                    .map_err(|e| format!("{name}:{}: {path}: {e}", line + 1))?;
            }
        }
    }
    // Each marked function where its item is: a method under its `impl`'s file module.
    for marked in crate::replace::marked(root, layout)? {
        let result = if let Some(binding) = marked.trait_binding {
            let target = crate::patch::target_path(&marked.target).expect("a marked method");
            let (module, owner, trait_name) = target.qualified.expect("a marked trait method");
            pass.lower_item(
                root,
                &format!("{module}::{owner}::{}", target.name),
                LowerItem::TraitMethod(&trait_name),
            )
            .and_then(|()| {
                let owner = binding.owner;
                pass.lower_item(
                    root,
                    &format!("{}::{}", owner.module, owner.item),
                    LowerItem::TraitOwner,
                )
            })
            .and_then(|()| {
                let declaration = binding.trait_decl;
                if declaration.module.split("::").next() == module.split("::").next() {
                    pass.lower_item(
                        root,
                        &format!("{}::{}", declaration.module, declaration.item),
                        LowerItem::TraitDeclaration,
                    )?;
                }
                Ok(())
            })
        } else {
            pass.lower(root, &marked.source, true)
        };
        result.map_err(|e| {
            format!(
                "#[sunrise_mod_api_macros::replaceable] on {}: {e}",
                marked.target
            )
        })?;
    }
    pass.shapes(root)?;
    if discovery {
        let crates: BTreeSet<_> = pass
            .entries
            .values()
            .filter(|entry| !entry.shape_only)
            .filter_map(|entry| entry.path.split("::").next())
            .map(str::to_owned)
            .collect();
        for krate in crates {
            let lib = if let Some(domain) = layout.domain(&krate) {
                domain.library(root)?
            } else {
                crate::source::crate_root(root, &krate)?.1
            };
            let file = pass.load(&lib)?;
            let start = pass.sources[file]
                .parsed
                .shebang
                .as_ref()
                .map_or(0, |s| s.len() + 1);
            pass.sources[file]
                .annotations
                .entry(start)
                .and_modify(|(_, text)| text.insert_str(0, "#![allow(deprecated)]\n"))
                .or_insert_with(|| (start, "#![allow(deprecated)]\n".into()));
        }
    }
    Ok(pass)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fixture(PathBuf);
    impl Fixture {
        fn new(game: &str) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "internals-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let fixture = Self(root);
            fixture.put(
                "crates/sunrise-client/Cargo.toml",
                "[package]\nname = 'sunrise-client'\nversion = '0.1.0'\n",
            );
            fixture.put("crates/sunrise-client/src/lib.rs", "mod game; mod entry;\n");
            fixture.put("crates/sunrise-client/src/game.rs", game);
            fixture.put("crates/sunrise-client/src/entry.rs", "fn start() {}\n");
            fixture
        }
        fn put(&self, path: &str, text: &str) {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        fn game(&self) -> String {
            fs::read_to_string(self.0.join("crates/sunrise-client/src/game.rs")).unwrap()
        }
        fn lower(&self) {
            self.put(
                "crates/lower/Cargo.toml",
                "[package]\nname = 'lower'\nversion = '0.1.0'\n",
            );
            self.put("crates/lower/src/lib.rs", "mod hidden;\n");
            self.put(
                "crates/lower/src/hidden.rs",
                "#[path = \"other.rs\"] mod inner;\nfn sibling() {}\n",
            );
            self.put(
                "crates/lower/src/other.rs",
                "struct Thing(u32); impl Thing { fn run(&self) {} fn unrelated(&self) {} }\n",
            );
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn catalog_is_read_only_and_staging_output_keeps_its_goldens() {
        fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
            let mut result = BTreeMap::new();
            for entry in fs::read_dir(root).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    result.extend(files(&path));
                } else {
                    let bytes = fs::read(&path).unwrap();
                    result.insert(path, bytes);
                }
            }
            result
        }
        let plain = Fixture::new("fn f() {}\n");
        plain.put("crates/sunrise-mod-api-gen/internals.txt", "");
        let before = files(&plain.0);
        let original = catalog(&plain.0).unwrap();
        assert_eq!(files(&plain.0), before);
        let widened = widen(&plain.0).unwrap();
        assert_eq!(plain.game(), "pub fn f() {}\n");
        assert_eq!(
            serde_json::to_value(original).unwrap(),
            serde_json::to_value(widened.entries).unwrap()
        );

        let diagnostic = Fixture::new("fn f() {}\n");
        diagnostic.put("crates/sunrise-mod-api-gen/internals.txt", "");
        let original = catalog(&diagnostic.0).unwrap();
        let discovered = discover(&diagnostic.0).unwrap();
        assert_eq!(
            diagnostic.game(),
            "#[deprecated(note = \"sunrise-internal:fn:sunrise_client::game::f\")]\npub fn f() {}\n"
        );
        assert_eq!(
            fs::read_to_string(diagnostic.0.join("crates/sunrise-client/src/lib.rs")).unwrap(),
            "#![allow(deprecated)]\nmod game; mod entry;\n"
        );
        assert_eq!(
            serde_json::to_value(original).unwrap(),
            serde_json::to_value(discovered.entries).unwrap()
        );
    }

    #[test]
    fn file_inner_conditions_filter_files_and_internals() {
        let fixture = Fixture::new("mod test_only; mod optional; mod runtime;");
        fixture.put(
            "crates/sunrise-client/src/game/test_only.rs",
            "#![cfg(test)]\nmod missing; struct Hidden(u32); fn test_helper() {}",
        );
        fixture.put(
            "crates/sunrise-client/src/game/optional.rs",
            "#![cfg(feature = \"extra\")]\nfn optional_helper() {}",
        );
        fixture.put("crates/sunrise-client/src/game/runtime.rs", "fn live() {}");
        for every_build in [false, true] {
            let files = ENTRY_DOMAIN.files(&fixture.0, every_build).unwrap();
            assert!(
                !files
                    .iter()
                    .any(|file| file.module.ends_with("::test_only"))
            );
            assert!(files.iter().any(|file| file.module.ends_with("::runtime")));
            let optional = files
                .iter()
                .find(|file| file.module.ends_with("::optional"));
            if every_build {
                assert!(optional.is_none());
            } else {
                assert_eq!(optional.unwrap().cfg, ["feature = \"extra\""]);
            }
        }
        let entries = widen_with(&fixture.0, &[]).unwrap().entries;
        assert!(
            !entries
                .iter()
                .any(|entry| entry.path.contains("::test_only::"))
        );
        assert!(
            entries
                .iter()
                .any(|entry| entry.path.ends_with("::runtime::live"))
        );
        let optional = entries
            .iter()
            .find(|entry| entry.path.ends_with("::optional::optional_helper"))
            .unwrap();
        assert_eq!(optional.cfg, "feature = \"extra\"");
    }

    #[test]
    fn game_area_moves_preserve_internals_and_modules() {
        let source = "struct Game; mod feature;";
        let module = "use super::Game; impl Game { fn action(&self) -> u8 { 7 } }";
        let before = Fixture::new(source);
        before.put("crates/sunrise-client/src/game/feature.rs", module);
        let after =
            Fixture::new("struct Game;\n#[path = \"game/runtime/feature.rs\"]\nmod feature;");
        after.put(
            "crates/sunrise-client/src/game/runtime/feature.rs",
            "include!(\"feature/shared.rs\");",
        );
        after.put(
            "crates/sunrise-client/src/game/runtime/feature/shared.rs",
            module,
        );
        fn modules(root: &Path) -> BTreeSet<String> {
            ENTRY_DOMAIN
                .files(root, true)
                .unwrap()
                .into_iter()
                .map(|file| file.module)
                .collect()
        }
        assert_eq!(modules(&before.0), modules(&after.0));
        assert_eq!(
            widen_with(&before.0, &[]).unwrap().entries,
            widen_with(&after.0, &[]).unwrap().entries
        );
        assert!(after.game().contains("pub mod feature;"));
    }

    #[test]
    fn path_declared_game_modules_survive_source_tree_relocation() {
        let mut fixture = Fixture::new(
            "struct Game;\nmod native_hooks;\n#[path = \"game/runtime/feature.rs\"]\nmod feature;\n#[path = \"game/network/lan_actions/mod.rs\"]\nmod lan_actions;",
        );
        fixture.put(
            "crates/sunrise-client/src/game/runtime/feature.rs",
            "use super::Game; impl Game { fn action(&self) {} }",
        );
        fixture.put(
            "crates/sunrise-client/src/game/native_hooks/mod.rs",
            "mod area;\ninclude!(\"shared.rs\");",
        );
        fixture.put(
            "crates/sunrise-client/src/game/native_hooks/shared.rs",
            "struct State;",
        );
        fixture.put(
            "crates/sunrise-client/src/game/native_hooks/area.rs",
            "use super::super::Game; impl Game { fn native_action(&self) {} }",
        );
        fixture.put(
            "crates/sunrise-client/src/game/network/lan_actions/mod.rs",
            "mod turns;\ninclude!(\"shared.rs\");",
        );
        fixture.put(
            "crates/sunrise-client/src/game/network/lan_actions/shared.rs",
            "struct GuestState;",
        );
        fixture.put(
            "crates/sunrise-client/src/game/network/lan_actions/turns.rs",
            "use crate::game::Game; impl Game { fn guest_action(&self) {} }",
        );
        let before = widen_with(&fixture.0, &[]).unwrap().entries;
        let moved = fixture.0.with_extension("relocated");
        fs::rename(&fixture.0, &moved).unwrap();
        fixture.0 = moved;
        let files = ENTRY_DOMAIN.files(&fixture.0, true).unwrap();
        assert!(files.iter().all(|file| file.path.starts_with(&fixture.0)));
        let modules: BTreeSet<_> = files.iter().map(|file| file.module.as_str()).collect();
        assert!(modules.contains("sunrise_client::game::feature"));
        assert!(modules.contains("sunrise_client::game::native_hooks::area"));
        assert!(modules.contains("sunrise_client::game::lan_actions::turns"));
        assert_eq!(before, widen_with(&fixture.0, &[]).unwrap().entries);
    }

    fn shapes_fixture(game: &str) -> Fixture {
        let fixture = Fixture::new(game);
        fixture.put(
            "crates/sunrise-client/Cargo.toml",
            "[package]\nname = 'sunrise-client'\nversion = '0.1.0'\n[dependencies]\nsunrise-items = { path = '../sunrise-items' }\n",
        );
        fixture.put(
            "crates/sunrise-items/Cargo.toml",
            "[package]\nname = 'sunrise-items'\nversion = '0.1.0'\n[lib]\npath = 'src/items.rs'\n",
        );
        fixture.put(
            "crates/sunrise-items/src/items.rs",
            "mod item_stack; mod kinds; pub use item_stack::ItemStack;\n",
        );
        fixture.put(
            "crates/sunrise-items/src/item_stack.rs",
            r#"use super::kinds::Kind as StackKind;
/// Source docs are not part of the shape.
#[derive(Clone)]
pub(crate) struct ItemStack { #[allow(dead_code)] kind: StackKind }
"#,
        );
        fixture.put(
            "crates/sunrise-items/src/kinds.rs",
            "#[cfg(feature = \"extra\")]\nenum Kind { Empty, Count(#[allow(dead_code)] u32) }\n",
        );
        fixture
    }

    #[test]
    #[ignore = "daily"]
    fn discovery_keeps_the_catalog_and_normal_output_and_reports_compiler_uses() {
        let game = "struct Thing { field: u32 }\nimpl Thing { fn method(&self) -> u32 { self.field } }\nfn free() {}\n";
        let normal = Fixture::new(game);
        let repeat = Fixture::new(game);
        let discovery = Fixture::new(game);
        for fixture in [&normal, &repeat, &discovery] {
            fixture.put(
                "crates/sunrise-client/src/lib.rs",
                "pub mod game; mod entry;\n",
            );
            fixture.put(
                "crates/lower/Cargo.toml",
                "[package]\nname='lower'\nversion='0.1.0'\n",
            );
            fixture.put("crates/lower/src/lib.rs", "pub fn direct() {}\n");
        }
        let lists = [("internals.txt", "lower::direct".into())];
        let expected = widen_with(&normal.0, &lists).unwrap();
        let ordinary = collect(&repeat.0, crate::LEGACY_LAYOUT, &lists, false)
            .unwrap()
            .finish()
            .unwrap();
        let marked = collect(&discovery.0, crate::LEGACY_LAYOUT, &lists, true)
            .unwrap()
            .finish()
            .unwrap();
        assert_eq!(expected.entries, marked.entries);
        assert_eq!(
            serde_json::to_vec(&expected.entries).unwrap(),
            serde_json::to_vec(&ordinary.entries).unwrap()
        );
        assert_eq!(normal.game(), repeat.game());
        assert!(!normal.game().contains("sunrise-internal:"));
        assert!(
            discovery
                .game()
                .contains("sunrise-internal:field:sunrise_client::game::Thing::field")
        );
        let out = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/isync-rustc-fixture")
            .join(std::process::id().to_string());
        fs::create_dir_all(&out).unwrap();
        let library = out.join("libsunrise_client.rlib");
        let compiled = std::process::Command::new("rustc")
            .args([
                "--edition=2024",
                "--crate-type=lib",
                "--crate-name=sunrise_client",
                "--error-format=json",
            ])
            .arg(discovery.0.join("crates/sunrise-client/src/lib.rs"))
            .arg("-o")
            .arg(&library)
            .output()
            .unwrap();
        assert!(
            compiled.status.success(),
            "{}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        assert!(
            !String::from_utf8_lossy(&compiled.stderr)
                .lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .any(|message| message["code"]["code"] == "deprecated"),
            "game must suppress its own deprecations"
        );
        let lower = out.join("liblower.rlib");
        let compiled = std::process::Command::new("rustc")
            .args(["--edition=2024", "--crate-type=lib", "--crate-name=lower"])
            .arg(discovery.0.join("crates/lower/src/lib.rs"))
            .arg("-o")
            .arg(&lower)
            .output()
            .unwrap();
        assert!(
            compiled.status.success(),
            "{}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let mod_source = out.join("mod.rs");
        fs::write(&mod_source, "use sunrise_client::game::*; macro_rules! run { ($t:expr) => { $t.method() } } pub fn uses(t: &Thing) -> u32 { free(); lower::direct(); run!(t) + t.field }").unwrap();
        let checked = std::process::Command::new("rustc")
            .args([
                "--edition=2024",
                "--crate-type=lib",
                "--crate-name=example",
                "--emit=metadata",
                "--error-format=json",
                "--extern",
            ])
            .arg(format!("sunrise_client={}", library.display()))
            .arg("--extern")
            .arg(format!("lower={}", lower.display()))
            .arg(&mod_source)
            .arg("-o")
            .arg(out.join("mod.rmeta"))
            .output()
            .unwrap();
        assert!(
            checked.status.success(),
            "{}",
            String::from_utf8_lossy(&checked.stderr)
        );
        let messages = String::from_utf8(checked.stderr).unwrap();
        for note in [
            "struct:sunrise_client::game::Thing",
            "field:sunrise_client::game::Thing::field",
            "method:sunrise_client::game::Thing::method",
            "fn:sunrise_client::game::free",
            "fn:lower::direct",
        ] {
            assert!(
                messages.contains(&format!("sunrise-internal:{note}")),
                "{note}: {messages}"
            );
        }
        fs::remove_dir_all(out).unwrap();
    }

    #[test]
    fn signatures_keep_field_and_variant_configuration() {
        let fixture = Fixture::new(
            r#"
struct Game {
    #[cfg(windows)] #[cfg_attr(unix, cfg(feature = "extra"))] #[doc = "hidden"] #[serde(default)] windows: u32,
    #[cfg(test)] test_field: u32,
}
enum Choice {
    #[cfg(windows)] #[doc = "hidden"] #[serde(rename = "x")] Windows,
    #[cfg(test)] Test,
}
union Value { #[cfg(windows)] windows: u32, #[cfg(test)] test_field: u32 }
"#,
        );
        let entries = widen_with(&fixture.0, &[]).unwrap().entries;
        let signature = |name: &str| {
            &entries
                .iter()
                .find(|e| e.path == format!("sunrise_client::game::{name}"))
                .unwrap()
                .signature
        };
        assert!(signature("Game").contains("cfg_attr"));
        for name in ["Game", "Choice", "Value"] {
            let signature = signature(name);
            assert!(signature.contains("cfg (windows)"), "{signature}");
            assert!(
                !signature.contains("test_field") && !signature.contains("Test"),
                "{signature}"
            );
            assert!(
                !signature.contains("doc") && !signature.contains("serde"),
                "{signature}"
            );
        }
    }

    #[test]
    fn ordinary_entry_resolves_glob_and_std_imports() {
        let fixture = shapes_fixture(
            "use sunrise_items::kinds::*; use std::cell::Cell; struct Game { kind: Kind, cell: Cell<u32> }\n",
        );
        let entries = widen_with(&fixture.0, &[]).unwrap().entries;
        let game = entries
            .iter()
            .find(|e| e.path == "sunrise_client::game::Game")
            .unwrap();
        assert!(!game.shape_only);
        assert_eq!(game.refs["Kind"], "sunrise_items::kinds::Kind");
        assert_eq!(game.refs["Cell"], "std::cell::Cell");
    }

    #[test]
    fn imports_of_crossing_foreign_types_resolve_and_the_rest_of_their_crate_does_not() {
        let fixture = shapes_fixture(
            "use winit::keyboard::KeyCode; use winit::event::ElementState as State; use winit::window::Window;\nstruct Game { key: KeyCode, state: State, window: Window }\n",
        );
        let entries = widen_with(&fixture.0, &[]).unwrap().entries;
        let game = entries
            .iter()
            .find(|e| e.path == "sunrise_client::game::Game")
            .unwrap();
        assert_eq!(game.refs["KeyCode"], "winit::keyboard::KeyCode");
        assert_eq!(game.refs["State"], "winit::event::ElementState");
        assert!(!game.refs.contains_key("Window"));
    }

    #[test]
    fn reachable_lower_shapes_are_transitive_and_visible_to_the_staged_table() {
        let fixture = shapes_fixture(
            "use std::time::Duration; struct Game { stack: sunrise_items::ItemStack, external: Duration }\n",
        );
        let result = widen_with(&fixture.0, &[]).unwrap();
        let shapes: Vec<_> = result
            .entries
            .iter()
            .filter(|entry| entry.shape_only)
            .collect();
        assert_eq!(
            shapes
                .iter()
                .map(|entry| entry.path.as_str())
                .collect::<Vec<_>>(),
            [
                "sunrise_items::item_stack::ItemStack",
                "sunrise_items::kinds::Kind"
            ]
        );
        assert_eq!(shapes[0].kind, "struct");
        assert_eq!(shapes[0].signature, "struct ItemStack { kind : StackKind }");
        assert_eq!(
            shapes[0].refs,
            BTreeMap::from([("StackKind".into(), "sunrise_items::kinds::Kind".into())])
        );
        assert_eq!(shapes[1].kind, "enum");
        assert_eq!(shapes[1].signature, "enum Kind { Empty , Count (u32) }");
        assert_eq!(shapes[1].cfg, "feature = \"extra\"");
        assert!(
            result
                .entries
                .iter()
                .all(|entry| !entry.path.starts_with("std::"))
        );
        let external = result
            .entries
            .iter()
            .find(|entry| entry.path == "sunrise_client::game::Game::external")
            .unwrap();
        assert_eq!(external.refs["Duration"], "std::time::Duration");
        // Each shape's module path, item and fields are public in the staged copy, and listed as
        // nothing more than the one shape entry.
        let source = |path: &str| {
            fs::read_to_string(fixture.0.join("crates/sunrise-items/src").join(path)).unwrap()
        };
        assert!(source("items.rs").starts_with("pub mod item_stack; pub mod kinds;"));
        assert!(
            source("item_stack.rs")
                .contains("pub struct ItemStack { #[allow(dead_code)] pub kind: StackKind }")
        );
        assert!(source("kinds.rs").contains("pub enum Kind"));
        assert!(
            result
                .entries
                .iter()
                .all(|entry| !entry.path.starts_with("sunrise_items::") || entry.shape_only)
        );
        assert_eq!(result.files, 5);
        let again = widen_with(&fixture.0, &[]).unwrap();
        assert_eq!(result.entries, again.entries);
        assert!(again.changed.is_empty());
    }

    #[test]
    fn macro_generated_types_widen_only_in_expansions() {
        let fixture = shapes_fixture(
            "macro_rules! types { () => { enum Hidden { Value } pub(crate) struct Restricted; pub struct Public; }; } types!(); fn value() -> Hidden { Hidden::Value }\n",
        );
        widen_with(&fixture.0, &[]).unwrap();
        let staged = fixture.game();
        assert!(staged.contains("pub enum Hidden"), "{staged}");
        assert!(staged.contains("pub struct Restricted"), "{staged}");
        assert!(staged.contains("pub struct Public"), "{staged}");
        assert!(!staged.contains("pub pub"), "{staged}");
        syn::parse_file(&staged).unwrap();
    }

    #[test]
    #[ignore = "daily"]
    fn staged_signatures_expose_private_types_and_traits() {
        let fixture = shapes_fixture("struct Game;\n");
        fixture.put("crates/sunrise-items/src/items.rs",
            "struct Hidden; trait Screen { type Page; } fn hidden() -> Hidden { Hidden } fn screen(_: &dyn Screen<Page = Hidden>) {}\n");
        widen_with(
            &fixture.0,
            &[(
                "internals.txt",
                "sunrise_items::hidden\nsunrise_items::screen\n".into(),
            )],
        )
        .unwrap();
        let staged =
            fs::read_to_string(fixture.0.join("crates/sunrise-items/src/items.rs")).unwrap();
        assert!(staged.contains("pub struct Hidden"), "{staged}");
        assert!(staged.contains("pub trait Screen"), "{staged}");
        assert!(staged.contains("pub fn hidden"), "{staged}");
        let output = fixture.0.join("staged.rlib");
        let compile = |source: &str| {
            let path = fixture.0.join("visibility.rs");
            fs::write(&path, source).unwrap();
            std::process::Command::new("rustc")
                .args([
                    "--crate-type=lib",
                    "--edition=2024",
                    "-Dprivate_interfaces",
                    "-Adead_code",
                ])
                .arg(path)
                .arg("-o")
                .arg(&output)
                .output()
                .unwrap()
        };
        assert!(compile(&staged).status.success());
        let mutant = staged.replace("pub struct Hidden", "struct Hidden");
        let refused = compile(&mutant);
        assert!(!refused.status.success());
        assert!(String::from_utf8_lossy(&refused.stderr).contains("more private"));
    }

    #[test]
    fn explicitly_listed_lower_layouts_are_widened() {
        let fixture = shapes_fixture("struct Game {}\n");
        fixture.put(
            "crates/sunrise-items/src/item_stack.rs",
            "pub(crate) struct ItemStack { count: u8 }\n",
        );
        let result = widen_with(
            &fixture.0,
            &[(
                "internals.txt",
                "sunrise_items::item_stack::ItemStack\n".into(),
            )],
        )
        .unwrap();
        let path = "sunrise_items::item_stack::ItemStack";
        let entry = result
            .entries
            .iter()
            .find(|entry| entry.path == path)
            .unwrap();
        assert!(!entry.shape_only);
        assert_eq!(entry.opaque_reason, None);
        let text =
            fs::read_to_string(fixture.0.join("crates/sunrise-items/src/item_stack.rs")).unwrap();
        assert!(
            text.contains("pub struct ItemStack { pub count: u8 }"),
            "{text}"
        );
    }

    #[test]
    fn shapes_from_optional_or_transitive_dependencies_stay_opaque() {
        for dependencies in [
            "sunrise-items = { path = '../sunrise-items', optional = true }",
            "",
        ] {
            let fixture = shapes_fixture("struct Game { stack: sunrise_items::ItemStack }\n");
            fixture.put(
                "crates/sunrise-client/Cargo.toml",
                &format!("[package]\nname = 'sunrise-client'\n[dependencies]\n{dependencies}\n"),
            );
            let widened = widen_with(&fixture.0, &[]).unwrap();
            let stack = widened
                .entries
                .iter()
                .find(|entry| entry.path == "sunrise_items::item_stack::ItemStack")
                .unwrap();
            assert_eq!(
                stack.opaque_reason,
                Some("not an unconditional game dependency")
            );
            let source =
                fs::read_to_string(fixture.0.join("crates/sunrise-items/src/item_stack.rs"))
                    .unwrap();
            assert!(source.contains("pub(crate) struct ItemStack"));
        }
    }

    #[test]
    fn an_unwalkable_shape_stays_opaque_instead_of_failing_staging() {
        let fixture = shapes_fixture("");
        let mut pass = Pass::default();
        pass.entry(
            "sunrise_items::missing",
            "sunrise_items::missing::Stack",
            "struct",
            &[],
            quote!(
                struct Stack {
                    count: u8,
                }
            ),
            TypeUses::default(),
        );
        pass.entries.values_mut().next().unwrap().shape_only = true;
        pass.shapes(&fixture.0).unwrap();
        let widened = pass.finish().unwrap();
        assert_eq!(
            widened.entries[0].opaque_reason,
            Some("shape module walk failed")
        );
    }

    #[test]
    fn non_exhaustive_stays_in_layout_signatures() {
        let fixture = Fixture::new(
            "#[non_exhaustive] #[derive(Clone)] struct Open { value: u8 }\nenum Cases { #[non_exhaustive] One { value: u8 } }\n",
        );
        let entries = widen_with(&fixture.0, &[]).unwrap().entries;
        let signature = |name: &str| {
            entries
                .iter()
                .find(|e| e.path == format!("sunrise_client::game::{name}"))
                .unwrap()
                .signature
                .clone()
        };
        assert_eq!(
            signature("Open"),
            "# [non_exhaustive] struct Open { value : u8 }"
        );
        assert_eq!(
            signature("Cases"),
            "enum Cases { # [non_exhaustive] One { value : u8 } }"
        );
    }

    #[test]
    fn listed_types_are_not_duplicated_and_shape_hashes_match_exposed_types() {
        let game = "struct Game { stack: sunrise_items::ItemStack }\n";
        let fixture = shapes_fixture(game);
        let shapes = widen_with(&fixture.0, &[]).unwrap();
        let listed = widen_with(
            &shapes_fixture(game).0,
            &[(
                "internals.txt",
                "sunrise_items::item_stack::ItemStack\nsunrise_items::kinds::Kind\n".into(),
            )],
        )
        .unwrap();
        for shape in shapes.entries.iter().filter(|entry| entry.shape_only) {
            let entries: Vec<_> = listed
                .entries
                .iter()
                .filter(|entry| entry.path == shape.path)
                .collect();
            assert_eq!(entries.len(), 1);
            assert!(!entries[0].shape_only);
            assert_eq!(entries[0].signature, shape.signature);
            assert_eq!(entries[0].hash, shape.hash);
            assert_eq!(entries[0].cfg, shape.cfg);
        }
    }

    #[test]
    fn resolution_uses_lexical_items_imports_reexports_and_the_crate_root() {
        let fixture = shapes_fixture(
            r#"use sunrise_items::ItemStack as RootStack;
struct Game;
mod nested {
    use super::RootStack;
    use sunrise_items::kinds::*;
    fn take(_: Option<RootStack>, _: Kind) -> sunrise_items::ItemStack { loop {} }
}
mod shadow {
    struct RootStack;
    fn take(_: RootStack) {}
}
mod root_lookup { fn take(_: RootStack, _: RootOnly) {} }
"#,
        );
        fixture.put(
            "crates/sunrise-client/src/lib.rs",
            "pub use sunrise_items::ItemStack as RootOnly; mod game; mod entry;\n",
        );
        let entries = widen_with(&fixture.0, &[]).unwrap().entries;
        let find = |path: &str| {
            entries
                .iter()
                .find(|entry| entry.path == format!("sunrise_client::game::{path}"))
                .unwrap()
        };
        assert_eq!(
            find("nested::take").refs["RootStack"],
            "sunrise_items::item_stack::ItemStack"
        );
        assert_eq!(
            find("nested::take").refs["Kind"],
            "sunrise_items::kinds::Kind"
        );
        assert!(find("shadow::take").refs.is_empty());
        // An enclosing module's imports are not inherited. Rust only falls back to the crate root.
        assert_eq!(
            find("root_lookup::take").refs,
            BTreeMap::from([(
                "RootOnly".into(),
                "sunrise_items::item_stack::ItemStack".into()
            )])
        );
        let json = serde_json::to_value(find("shadow::RootStack")).unwrap();
        assert!(json.get("shape_only").is_none());
        assert!(json.get("refs").is_none());
    }

    #[test]
    fn cyclic_shapes_keep_distinct_imports_and_skip_generic_parameters() {
        let fixture =
            shapes_fixture("struct Game<T> { stack: ::sunrise_items::ItemStack, marker: T }\n");
        fixture.put(
            "crates/sunrise-client/src/lib.rs",
            "pub use sunrise_items::Ignored as T; mod game; mod entry;\n",
        );
        fixture.put(
            "crates/sunrise-items/src/items.rs",
            r#"pub mod item_stack;
pub use item_stack::ItemStack;
pub struct Ignored;
#[cfg(feature = "shapes")]
pub mod first {
    use crate::item::item_stack::ItemStack;
    pub enum Kind { Stack(Box<ItemStack>) }
}
pub mod second { pub enum Kind { Empty } }
"#,
        );
        fixture.put(
            "crates/sunrise-items/src/item_stack.rs",
            r#"use crate::{first::Kind as First, second::{self, Kind as Second}};
pub struct ItemStack { a: First, b: Second, c: second::Kind }
"#,
        );
        let entries = widen_with(&fixture.0, &[]).unwrap().entries;
        assert!(!entries.iter().any(|entry| entry.path.ends_with("Ignored")));
        let shapes: Vec<_> = entries.iter().filter(|entry| entry.shape_only).collect();
        assert_eq!(shapes.len(), 3);
        let stack = shapes
            .iter()
            .find(|entry| entry.path.ends_with("ItemStack"))
            .unwrap();
        assert_eq!(
            stack.refs,
            BTreeMap::from([
                ("First".into(), "sunrise_items::first::Kind".into()),
                ("Second".into(), "sunrise_items::second::Kind".into()),
                ("second::Kind".into(), "sunrise_items::second::Kind".into()),
            ])
        );
        let first = shapes
            .iter()
            .find(|entry| entry.path == "sunrise_items::first::Kind")
            .unwrap();
        assert_eq!(first.cfg, "feature = \"shapes\"");
        let listed = widen_with(
            &fixture.0,
            &[("internals.txt", "sunrise_items::first::Kind".into())],
        )
        .unwrap()
        .entries;
        let declared = listed
            .iter()
            .find(|entry| entry.path == first.path)
            .unwrap();
        assert!(!declared.shape_only);
        assert_eq!(declared.cfg, first.cfg);
        assert_eq!(declared.hash, first.hash);
    }

    #[test]
    fn restricted_game_imports_widen_but_macro_imports_stay() {
        let fixture = Fixture::new(
            r#"mod moved {
    pub(super) use std::collections::HashMap;
    pub(in crate::game) use std::vec::{Vec as List, IntoIter};
    use std::fmt;
    macro_rules! local { () => {} }
    pub(super) use local;
}
mod macros { macro_rules! shared { () => {} } pub(crate) use shared; }
pub(crate) use macros::shared as reexported;
"#,
        );
        widen_with(&fixture.0, &[]).unwrap();
        let source = fixture.game();
        for expected in [
            "    pub use std::collections::HashMap;",
            "    pub use std::vec::{Vec as List, IntoIter};",
            "    use std::fmt;",
            "    pub(super) use local;",
            "pub(crate) use shared; }",
            "pub(crate) use macros::shared as reexported;",
        ] {
            assert!(
                source.contains(expected),
                "missing {expected:?} in {source}"
            );
        }
        syn::parse_file(&source).unwrap();
    }

    #[test]
    fn widens_items_without_touching_uses_trait_impls_or_local_items() {
        let fixture = Fixture::new(
            r#"use std::fmt;
pub(crate) struct Game<'a> { world: u32, marker: &'a str }
struct Tuple(#[allow(dead_code)] u8, pub(crate) u16);
enum Kind { Named { value: u8 }, Tuple(u16) }
union Bits { byte: u8, word: u32 }
const LIMIT: u32 = 4;
const _: () = assert!(LIMIT == 4);
static COUNT: u32 = 0;
type Alias = u32;
trait Trait { fn call(&self); }
impl<'a> Game<'a> {
    const SIZE: u32 = 4;
    #[inline] pub(super) async fn call(&self) { struct Local; }
    #[cfg(test)] fn test_method() {}
}
impl Trait for Game<'_> { fn call(&self) {} }
macro_rules! untouched { () => { struct MacroItem; } }
#[cfg(test)] mod tests { struct Private; }
#[cfg(test)] struct TestItem;
#[test] fn test_function() {}
#[bench] fn bench_function() {}
mod inline { struct Inner; }
// café: span columns after non-ASCII text are character-based.
const LABEL: &str = "é"; struct AfterUnicode;
"#,
        );
        let result = widen_with(&fixture.0, &[]).unwrap();
        let source = fixture.game();
        for expected in [
            "pub struct Game",
            "pub world: u32",
            "pub marker:",
            "pub struct Tuple(#[allow(dead_code)] pub u8, pub u16)",
            "pub enum Kind { Named { value: u8 }, Tuple(u16) }",
            "pub union Bits { pub byte: u8, pub word: u32 }",
            "pub const LIMIT",
            "pub static COUNT",
            "pub type Alias",
            "pub trait Trait",
            "pub const SIZE",
            "pub async fn call",
            "pub mod inline { pub struct Inner; }",
            "pub struct AfterUnicode;",
        ] {
            assert!(
                source.contains(expected),
                "missing {expected:?} in {source}"
            );
        }
        assert!(!source.contains("pub const _:"));
        for unchanged in [
            "const _: () = assert!(LIMIT == 4);",
            "use std::fmt;",
            "struct Local;",
            "#[cfg(test)] fn test_method() {}",
            "impl Trait for Game<'_> { fn call(&self) {} }",
            "macro_rules! untouched { () => { pub struct MacroItem; } }",
            "#[cfg(test)] mod tests { struct Private; }",
            "#[cfg(test)] struct TestItem;",
            "#[test] fn test_function() {}",
            "#[bench] fn bench_function() {}",
        ] {
            assert!(source.contains(unchanged), "changed {unchanged:?}");
        }
        syn::parse_file(&source).unwrap();
        let field = result
            .entries
            .iter()
            .find(|entry| entry.path == "sunrise_client::game::Game<'_>::world")
            .unwrap();
        assert_eq!(field.signature, "u32");
        assert_eq!(field.hash, "d7649d428b9ff33d");
        assert!(
            result
                .entries
                .iter()
                .any(|entry| entry.path == "sunrise_client::game::Game<'_>::call")
        );
        assert!(
            !result
                .entries
                .iter()
                .any(|entry| entry.path.contains("TestItem")
                    || entry.path.contains("Local")
                    || entry.path.ends_with("test_function")
                    || entry.path.ends_with("bench_function")
                    || entry.path.ends_with("::_"))
        );
    }

    #[test]
    fn selected_lower_method_and_its_modules_and_receiver_become_reachable() {
        let fixture = Fixture::new("struct Game;\n");
        fixture.lower();
        let result = widen_with(
            &fixture.0,
            &[(
                "internals.txt",
                "# list\nlower::hidden::inner::Thing::run\n".into(),
            )],
        )
        .unwrap();
        let read = |path| fs::read_to_string(fixture.0.join(path)).unwrap();
        assert_eq!(read("crates/lower/src/lib.rs"), "pub mod hidden;\n");
        assert_eq!(
            read("crates/lower/src/hidden.rs"),
            "#[path = \"other.rs\"] pub mod inner;\nfn sibling() {}\n"
        );
        assert_eq!(
            read("crates/lower/src/other.rs"),
            "pub struct Thing(u32); impl Thing { pub fn run(&self) {} fn unrelated(&self) {} }\n"
        );
        assert!(
            result
                .entries
                .iter()
                .any(|entry| entry.path == "lower::hidden::inner::Thing::run")
        );
        assert!(
            !result
                .entries
                .iter()
                .any(|entry| entry.path.contains("unrelated") || entry.path.contains("sibling"))
        );
    }

    /// Only fragments some build compiles are opened, and only the standard `include!` is
    /// followed; an inline module's fragments are widened with the module.
    #[test]
    fn lower_scopes_follow_only_compilable_standard_includes_inside_the_root() {
        let fixture = Fixture::new("");
        fixture.lower();
        fixture.put(
            "crates/lower/src/hidden.rs",
            r#"
#[cfg(unix)]
include!("unix.rs");
mod shadow {
    macro_rules! include { ($($t:tt)*) => {}; }
    include!("no such file");
}
mod child { include!("child.rs"); }
fn selected() { child::helper(); }
"#,
        );
        // The nested include can never compile under its gates: `gone.rs` is never opened.
        fixture.put(
            "crates/lower/src/unix.rs",
            "#[cfg(not(unix))]
include!(\"gone.rs\");
fn on_unix() {}
",
        );
        fixture.put(
            "crates/lower/src/child.rs",
            "pub(super) fn helper() {}
",
        );
        let mut pass = Pass::default();
        pass.lower(&fixture.0, "lower::hidden::selected", true)
            .unwrap();
        pass.finish().unwrap();
        let child = fs::read_to_string(fixture.0.join("crates/lower/src/child.rs")).unwrap();
        assert_eq!(child, "pub fn helper() {}\n");
    }

    #[test]
    fn a_later_include_macro_does_not_hide_an_earlier_fragment() {
        let fixture = Fixture::new("");
        fixture.lower();
        fixture.put(
            "crates/lower/src/hidden.rs",
            r#"
include!("earlier.rs");
macro_rules! include { ($($t:tt)*) => {}; }
include!("absent.rs");
"#,
        );
        fixture.put("crates/lower/src/earlier.rs", "fn selected() {}\n");
        let dir = fixture.0.join("crates/lower/src");
        let fragment = dir.join("earlier.rs");
        let files = mod_source::modules::walk_module_files(
            "lower".into(),
            dir.join("lib.rs"),
            dir,
            false,
            false,
            |_, source| syn::parse_file(source).map_err(|e| e.to_string()),
        )
        .unwrap();
        assert!(
            files
                .iter()
                .any(|file| file.included && file.path == fragment)
        );

        let mut pass = Pass::default();
        pass.lower(&fixture.0, "lower::hidden::selected", false)
            .unwrap();
        pass.finish().unwrap();
        assert_eq!(
            fs::read_to_string(fragment).unwrap(),
            "pub fn selected() {}\n"
        );
    }

    /// A module reached from a fragment through a link out of the root is refused, and the file
    /// it names is left as it was. Unix only: creating a link on Windows needs Developer Mode or
    /// an administrator, so the test could not set its fixture up there.
    #[cfg(unix)]
    #[test]
    fn a_module_reached_through_a_link_out_of_the_root_is_refused() {
        let fixture = Fixture::new("");
        fixture.lower();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("elsewhere.rs");
        fs::write(&target, "fn far() {}\n").unwrap();
        fixture.put(
            "crates/lower/src/child.rs",
            "#[path = \"link.rs\"] pub(super) mod linked;\n",
        );
        let link = fixture.0.join("crates/lower/src/link.rs");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).unwrap();
        // Windows makes file links only with Developer Mode on (or as an administrator).
        #[cfg(windows)]
        if let Err(error) = std::os::windows::fs::symlink_file(&target, &link) {
            eprintln!("skipping the link-out-of-the-root check: no symlink here ({error})");
            return;
        }
        fixture.put(
            "crates/lower/src/hidden.rs",
            "mod child { include!(\"child.rs\"); }\nfn selected() {}\n",
        );
        let refused = Pass::default()
            .lower(&fixture.0, "lower::hidden::child::linked::far", true)
            .unwrap_err();
        assert!(refused.contains("elsewhere.rs"), "{refused}");
        assert_eq!(fs::read_to_string(&target).unwrap(), "fn far() {}\n");
    }

    #[test]
    fn required_lower_fragment_errors_name_the_file() {
        let fixture = Fixture::new("");
        fixture.lower();
        fixture.put(
            "crates/lower/src/hidden.rs",
            r#"
#[cfg_attr(not(test), cfg(any()))]
include!("disabled.rs");
include!("fragments/outer.rs");
fn selected() { helper(); }
"#,
        );
        fixture.put(
            "crates/lower/src/fragments/outer.rs",
            r#"include!("required.rs");"#,
        );
        let fragment = "crates/lower/src/fragments/required.rs";
        let stage_scope = || Pass::default().lower(&fixture.0, "lower::hidden::selected", true);
        let missing = stage_scope().unwrap_err();
        assert!(missing.contains("required.rs:"), "{missing}");

        fixture.put(fragment, "fn =");
        let invalid = stage_scope().unwrap_err();
        assert!(invalid.contains("required.rs:"), "{invalid}");

        fixture.put(fragment, r#"include!(".././hidden.rs");"#);
        let cycle = stage_scope().unwrap_err();
        assert!(cycle.contains("hidden.rs:"), "{cycle}");

        // `disabled.rs` is still absent: the non-test pass never opens it.
        fixture.put(fragment, "fn helper() {}");
        stage_scope().unwrap();
    }

    #[test]
    #[ignore = "daily"]
    fn listed_function_module_helpers_compile_from_outside() {
        let fixture = Fixture::new("struct Game;\n");
        fixture.lower();
        fixture.put("crates/lower/src/hidden.rs", "const VALUE: u32 = 5; fn helper() -> u32 { 7 } #[sunrise_mod_api_macros::replaceable] fn listed() -> u32 { VALUE + helper() }\n");

        widen_with(&fixture.0, &[]).unwrap();
        // This standalone rustc fixture has no Cargo dependencies; the marker is a no-op.
        let file = fixture.0.join("crates/lower/src/hidden.rs");
        fs::write(
            &file,
            fs::read_to_string(&file)
                .unwrap()
                .replace("#[sunrise_mod_api_macros::replaceable]", ""),
        )
        .unwrap();
        let out = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("fnr-lower-external-{}", std::process::id()));
        fs::create_dir_all(&out).unwrap();
        let result = std::process::Command::new("rustc")
            .args(["--edition=2024", "--crate-type=rlib", "--crate-name=lower"])
            .arg(fixture.0.join("crates/lower/src/lib.rs"))
            .arg("--out-dir")
            .arg(&out)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let copied = out.join("copied.rs");
        fs::write(
            &copied,
            "pub fn copied() -> u32 { lower::hidden::VALUE + lower::hidden::helper() }",
        )
        .unwrap();
        let result = std::process::Command::new("rustc")
            .args([
                "--edition=2024",
                "--crate-type=lib",
                "--emit=metadata",
                "-Dwarnings",
                "--extern",
            ])
            .arg(format!("lower={}", out.join("liblower.rlib").display()))
            .arg(&copied)
            .arg("--out-dir")
            .arg(&out)
            .output()
            .unwrap();
        fs::remove_dir_all(out).unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }

    #[test]
    fn marked_replaceable_functions_are_widened() {
        let fixture = Fixture::new("struct Game;\n");
        fixture.lower();
        let file = fixture.0.join("crates/lower/src/other.rs");
        let text = fs::read_to_string(&file)
            .unwrap()
            .replace("fn run", "#[sunrise_mod_api_macros::replaceable] fn run");
        fs::write(file, text).unwrap();
        let result = widen_with(&fixture.0, &[]).unwrap();
        assert!(
            result
                .entries
                .iter()
                .any(|entry| entry.path == "lower::hidden::inner::Thing::run")
        );
        assert!(
            fs::read_to_string(fixture.0.join("crates/lower/src/other.rs"))
                .unwrap()
                .contains("pub fn run")
        );
    }

    #[test]
    fn ineligible_marker_is_an_error_and_does_not_write_sources() {
        let fixture = Fixture::new("struct Game;\n");
        fixture.lower();
        fixture.put(
            "crates/lower/src/other.rs",
            "#[sunrise_mod_api_macros::replaceable] const fn missing() {} ",
        );
        let error =
            widen_with(&fixture.0, &[("internals.txt", "# one\n# two\n".into())]).unwrap_err();
        assert!(
            error.replace('\\', "/").contains(
                "#[sunrise_mod_api_macros::replaceable] on lower::hidden::inner::missing"
            ),
            "{error}"
        );
        assert_eq!(fixture.game(), "struct Game;\n");
    }

    #[test]
    fn signatures_track_bounds_and_types_but_not_bodies_or_docs() {
        let one = Fixture::new(
            "/// one\nstruct Game<T> where T: Copy { value: T }\nfn work() -> u32 { 1 }\n",
        );
        let two = Fixture::new(
            "/// two\nstruct Game<T> where T: Clone { value: T }\nfn work() -> u32 { 2 }\n",
        );
        let first = widen_with(&one.0, &[]).unwrap();
        let second = widen_with(&two.0, &[]).unwrap();
        let lookup = |entries: Vec<Internal>| {
            entries
                .into_iter()
                .map(|entry| (entry.path.clone(), entry))
                .collect::<BTreeMap<_, _>>()
        };
        let (first, second) = (lookup(first.entries), lookup(second.entries));
        assert_ne!(
            first["sunrise_client::game::Game"].hash,
            second["sunrise_client::game::Game"].hash
        );
        assert_eq!(
            first["sunrise_client::game::work"],
            second["sunrise_client::game::work"]
        );
    }

    #[test]
    fn manifest_is_sorted_deterministic_and_independent_of_visibility() {
        let game = "pub struct Game;\nimpl Game { pub fn z(&self) {} fn a(&self) {} }\n";
        let one = Fixture::new(game);
        let two = Fixture::new(game);
        let first = widen_with(&one.0, &[]).unwrap();
        let second = widen_with(&two.0, &[]).unwrap();
        assert_eq!(
            serde_json::to_string(&first.entries).unwrap(),
            serde_json::to_string(&second.entries).unwrap()
        );
        assert!(
            first
                .entries
                .windows(2)
                .all(|pair| pair[0].path < pair[1].path)
        );
        let again = widen_with(&one.0, &[]).unwrap();
        assert_eq!(first.entries, again.entries);
        assert!(again.changed.is_empty());
    }

    fn by_key(entries: &[Internal]) -> BTreeMap<(String, &'static str, String), String> {
        entries
            .iter()
            .map(|e| ((e.path.clone(), e.kind, e.cfg.clone()), e.hash.clone()))
            .collect()
    }

    #[test]
    fn a_field_and_a_method_of_one_name_are_both_listed() {
        let fixture = Fixture::new(
            "struct Round { listening: bool }\nimpl Round { fn listening(&self) -> bool { self.listening } }\n",
        );
        let entries = by_key(&widen_with(&fixture.0, &[]).unwrap().entries);
        let path = "sunrise_client::game::Round::listening".to_owned();
        assert!(entries.contains_key(&(path.clone(), "field", String::new())));
        assert!(entries.contains_key(&(path, "method", String::new())));
    }

    #[test]
    fn a_method_fingerprint_follows_its_impl_bounds_but_not_trait_docs() {
        let hashes = |game: &str| by_key(&widen_with(&Fixture::new(game).0, &[]).unwrap().entries);
        let key = |path: &str, kind| (format!("sunrise_client::game::{path}"), kind, String::new());
        let loose = hashes(
            "struct Slots<K>(K);\nimpl<K: PartialEq> Slots<K> { fn new(k: K) -> Self { Self(k) } }\ntrait Ctl {\n    /// One.\n    fn go(&self);\n}\n",
        );
        let tight = hashes(
            "struct Slots<K>(K);\nimpl<K: PartialEq + Clone> Slots<K> { fn new(k: K) -> Self { Self(k) } }\ntrait Ctl {\n    /// Two.\n    fn go(&self);\n}\n",
        );
        let new = key("Slots<K>::new", "method");
        assert_ne!(loose[&new], tight[&new]);
        let ctl = key("Ctl", "trait");
        assert_eq!(loose[&ctl], tight[&ctl]);
    }

    #[test]
    fn guarded_alternatives_are_listed_under_their_conditions() {
        let fixture = Fixture::new(
            "mod pad {\n    #[cfg(feature = \"controllers\")]\n    mod hardware;\n    #[cfg(not(feature = \"controllers\"))]\n    mod hardware { type PadId = usize; }\n    mod nested { mod leaf; }\n}\n",
        );
        fixture.put(
            "crates/sunrise-client/src/game/pad/hardware.rs",
            "type PadId = gilrs::GamepadId;\n",
        );
        fixture.put(
            "crates/sunrise-client/src/game/pad/nested/leaf.rs",
            "struct Leaf;\n",
        );
        let entries = widen_with(&fixture.0, &[]).unwrap().entries;
        let pad: Vec<_> = entries
            .iter()
            .filter(|e| e.path == "sunrise_client::game::pad::hardware::PadId")
            .map(|e| (e.cfg.as_str(), e.signature.as_str()))
            .collect();
        assert_eq!(
            pad,
            [
                (
                    "feature = \"controllers\"",
                    "type PadId = gilrs :: GamepadId ;"
                ),
                ("not (feature = \"controllers\")", "type PadId = usize ;"),
            ]
        );
        assert!(
            entries
                .iter()
                .any(|e| e.path == "sunrise_client::game::pad::nested::leaf::Leaf")
        );
        assert!(
            fs::read_to_string(
                fixture
                    .0
                    .join("crates/sunrise-client/src/game/pad/hardware.rs")
            )
            .unwrap()
            .starts_with("pub type PadId")
        );
    }

    #[test]
    fn cyclic_globs_and_self_prefix_imports_terminate_and_resolve() {
        let fixture = Fixture::new(
            r#"
mod side {
    pub mod sub {
        pub struct SubValue;
        pub fn sub() -> SubValue { SubValue }
        pub fn helper() {}
    }
}
pub use side::sub;
use sub::{SubValue, helper, sub};

mod a {
    pub use super::b::*;
    pub struct FromA;
}
mod b {
    pub use super::a::*;
    use super::*;
    use a::*;
    use external_missing::glob::*;
    fn use_both(_: FromA, _: SubValue) {
        helper();
        sub();
        missing_call();
    }
}
fn caller(_: SubValue) {
    helper();
    sub();
}
"#,
        );
        let entries = widen_with(&fixture.0, &[]).unwrap().entries;
        let find = |path: &str| {
            entries
                .iter()
                .find(|entry| entry.path == format!("sunrise_client::game::{path}"))
                .unwrap()
        };
        let use_both = find("b::use_both");
        assert_eq!(use_both.refs["FromA"], "sunrise_client::game::a::FromA");
        assert_eq!(
            use_both.refs["SubValue"],
            "sunrise_client::game::side::sub::SubValue"
        );
        assert_eq!(
            use_both.refs["helper"],
            "sunrise_client::game::side::sub::helper"
        );
        assert!(!use_both.refs.contains_key("missing_call"));

        let caller = find("caller");
        assert_eq!(
            caller.refs["SubValue"],
            "sunrise_client::game::side::sub::SubValue"
        );
        assert_eq!(
            caller.refs["helper"],
            "sunrise_client::game::side::sub::helper"
        );
    }
}
