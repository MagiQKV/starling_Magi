//! The replacement ABI closure (`replaceable_abi.json`): each admitted slot's resolved signature and the canonical definition of every type it reaches.
use super::rust::print;
use crate::functions::{Function, FunctionIndex};
use crate::index::{Found, Index, ItemId};
use quote::ToTokens;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use syn::visit_mut::VisitMut;
use syn::{FnArg, Item, ReturnType, Type};

/// The export's file name, written beside the surface document.
pub const FILE: &str = "replaceable_abi.json";

/// The export's schema version.
pub const SCHEMA: u32 = 1;

/// The crates whose paths are written by their last segment.
const STD: &[&str] = &["std", "core", "alloc"];

/// Single-segment names that resolve outside the index and are not unresolved paths.
const KNOWN: &[&str] = &[
    "bool", "char", "str", "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64",
    "i128", "isize", "f32", "f64", "String", "Vec", "Option", "Result", "Box",
];

/// Every admitted replacement slot with the types reachable from its signature.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplaceableAbi {
    pub schema: u32,
    /// By the function index's key.
    pub slots: BTreeMap<String, SlotAbi>,
    /// By canonical path: every definition reached from any slot.
    pub types: BTreeMap<String, TypeAbi>,
    /// Paths and modules the walk could not resolve, which stay as written in the signatures.
    pub unresolved: Vec<String>,
}

/// One slot: its signature with aliases and paths resolved and lifetimes erased.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotAbi {
    pub signature: String,
    /// The types its signature names, by value or reference, as keys of `types`, which record each one's visibility.
    pub uses: Vec<String>,
    /// Per parameter in order (a receiver is parameter 0) and then the return type: the visibility of each type it names; empty in an export that predates it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_visibilities: Vec<ParamVisibility>,
}

/// The types one parameter or the return type names, each with its visibility.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParamVisibility {
    /// The parameter's position, or `return`.
    pub param: String,
    /// By key of `types`.
    pub types: BTreeMap<String, String>,
}

/// One reached definition: fields in order, `repr`, generic parameters, variants and discriminants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeAbi {
    pub kind: String,
    /// SHA-256 of `definition`, hex.
    pub fingerprint: String,
    pub definition: String,
    /// The types its fields name, as keys of `types`: a slot reaches the closure of its `uses`.
    pub uses: Vec<String>,
    /// The item's visibility as written: `pub`, `pub(crate)`, `pub(in path)` or `private`; empty in an export that predates it.
    #[serde(default)]
    pub visibility: String,
    /// Each struct or union field's visibility by its label (name or position, `#[cfg]` prefixed); an enum's variants share its visibility.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub field_visibilities: BTreeMap<String, String>,
}

impl ReplaceableAbi {
    pub fn to_json(&self) -> String {
        let mut text = serde_json::to_string_pretty(self).expect("the replacement ABI serializes");
        text.push('\n');
        text
    }
}

struct Described {
    key: String,
    kind: String,
    fingerprint: String,
    definition: String,
    visibility: String,
    field_visibilities: BTreeMap<String, String>,
    deps: Vec<ItemId>,
}

/// A slot's resolved signature, the types it names, and those each parameter and the return type name.
struct Resolved {
    signature: String,
    reach: HashSet<ItemId>,
    params: Vec<(String, HashSet<ItemId>)>,
}

struct Collector<'i, 'a> {
    index: &'i mut Index<'a>,
    unresolved: BTreeSet<String>,
    described: HashMap<ItemId, Described>,
    /// Canonical path to the identity (definition and visibilities) that took it, so a cfg-gated twin gets its own key.
    taken: HashMap<String, String>,
}

/// Collects the ABI closure of the admitted slots of `functions`, resolving through `index`.
pub(super) fn collect(
    root: &Path,
    functions: &FunctionIndex,
    index: &mut Index<'_>,
) -> Result<ReplaceableAbi, String> {
    let mut collector = Collector {
        index,
        unresolved: BTreeSet::new(),
        described: HashMap::new(),
        taken: HashMap::new(),
    };
    let mut by_file: BTreeMap<&str, Vec<(&String, &Function)>> = BTreeMap::new();
    for (key, function) in &functions.functions {
        by_file
            .entry(function.file.as_str())
            .or_default()
            .push((key, function));
    }
    let mut raw = Vec::new();
    for (file, list) in by_file {
        let path = crate::functions::source_path(root, file)?;
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        for (key, function) in list {
            let [start, end] = function.span;
            let source = text
                .get(start..end)
                .ok_or_else(|| format!("{file} has no bytes {start}..{end} for `{key}`"))?;
            let item: syn::ImplItemFn =
                syn::parse_str(source).map_err(|error| format!("{key}: {error}"))?;
            let resolved = collector.slot(functions, key, function, &item.sig);
            raw.push((key.clone(), resolved));
        }
    }
    let mut roots = HashSet::new();
    for (_, resolved) in &raw {
        roots.extend(resolved.reach.iter().copied());
    }
    collector.close(roots);
    let key_of = |id: &ItemId| collector.described.get(id).map(|done| done.key.clone());
    let slots = raw
        .iter()
        .map(|(key, resolved)| {
            let uses: BTreeSet<String> = resolved.reach.iter().filter_map(key_of).collect();
            let param_visibilities = resolved
                .params
                .iter()
                .filter(|(_, ids)| !ids.is_empty())
                .map(|(param, ids)| ParamVisibility {
                    param: param.clone(),
                    types: ids
                        .iter()
                        .filter_map(|id| collector.described.get(id))
                        .map(|done| (done.key.clone(), done.visibility.clone()))
                        .collect(),
                })
                .collect();
            (
                key.clone(),
                SlotAbi {
                    signature: resolved.signature.clone(),
                    uses: uses.into_iter().collect(),
                    param_visibilities,
                },
            )
        })
        .collect();
    let types = collector
        .described
        .values()
        .map(|done| {
            let uses: BTreeSet<String> = done.deps.iter().filter_map(key_of).collect();
            (
                done.key.clone(),
                TypeAbi {
                    kind: done.kind.clone(),
                    fingerprint: done.fingerprint.clone(),
                    definition: done.definition.clone(),
                    uses: uses.into_iter().collect(),
                    visibility: done.visibility.clone(),
                    field_visibilities: done.field_visibilities.clone(),
                },
            )
        })
        .collect();
    Ok(ReplaceableAbi {
        schema: SCHEMA,
        slots,
        types,
        unresolved: collector.unresolved.iter().cloned().collect(),
    })
}

impl Collector<'_, '_> {
    /// The slot's resolved signature and the ids of the types it names, in all and per parameter.
    fn slot(
        &mut self,
        functions: &FunctionIndex,
        key: &str,
        function: &Function,
        sig: &syn::Signature,
    ) -> Resolved {
        let krate = function.module.split("::").next().unwrap_or_default();
        let library = functions
            .crates
            .get(krate)
            .map_or(krate, |facts| facts.library.as_str());
        let path: Vec<String> = function
            .module
            .split("::")
            .skip(1)
            .map(str::to_owned)
            .collect();
        let module = match self.index.module(library, &path) {
            Ok(module) => module,
            Err(error) => {
                self.unresolved.insert(format!("{key}: {error}"));
                return Resolved {
                    signature: print(sig.to_token_stream()),
                    reach: HashSet::new(),
                    params: Vec::new(),
                };
            }
        };
        let mut canon = Canon::new(
            &mut *self.index,
            &mut self.unresolved,
            module,
            names(&sig.generics),
        );
        if let Some(mut owner) = owner_type(key, &function.module) {
            canon.visit_type_mut(&mut owner);
            canon.owner_reach = std::mem::take(&mut canon.reach);
            canon.owner = Some(owner);
        }
        let mut inputs = Vec::new();
        let mut reach = HashSet::new();
        let mut params = Vec::new();
        for (position, argument) in sig.inputs.iter().enumerate() {
            match argument {
                FnArg::Receiver(receiver) => {
                    let Some(owner) = canon.owner.clone() else {
                        continue;
                    };
                    canon.reach.extend(canon.owner_reach.iter().copied());
                    let ty = match &receiver.reference {
                        Some(_) => Type::Reference(syn::TypeReference {
                            and_token: Default::default(),
                            lifetime: None,
                            mutability: receiver.mutability,
                            elem: Box::new(owner),
                        }),
                        None => owner,
                    };
                    inputs.push(print(ty.to_token_stream()));
                }
                FnArg::Typed(typed) => {
                    let mut ty = (*typed.ty).clone();
                    canon.visit_type_mut(&mut ty);
                    inputs.push(print(ty.to_token_stream()));
                }
            }
            let named = std::mem::take(&mut canon.reach);
            reach.extend(named.iter().copied());
            params.push((position.to_string(), named));
        }
        let output = match &sig.output {
            ReturnType::Default => String::new(),
            ReturnType::Type(_, ty) => {
                let mut ty = (**ty).clone();
                canon.visit_type_mut(&mut ty);
                format!(" -> {}", print(ty.to_token_stream()))
            }
        };
        let named = std::mem::take(&mut canon.reach);
        reach.extend(named.iter().copied());
        params.push(("return".to_owned(), named));
        let mut generics = sig.generics.clone();
        generics.params = std::mem::take(&mut generics.params)
            .into_iter()
            .filter(|param| !matches!(param, syn::GenericParam::Lifetime(_)))
            .collect();
        canon.visit_generics_mut(&mut generics);
        let bounds = format!(
            "{}{}",
            print(generics.to_token_stream()),
            generics
                .where_clause
                .as_ref()
                .map_or(String::new(), |clause| format!(
                    " {}",
                    print(clause.to_token_stream())
                ))
        );
        let signature = format!("fn{bounds}({}){output}", inputs.join(", "));
        reach.extend(canon.reach);
        Resolved {
            signature,
            reach,
            params,
        }
    }

    /// Describes every definition reachable from `roots`; a cycle is described once.
    fn close(&mut self, roots: HashSet<ItemId>) {
        let mut seen = HashSet::new();
        let mut stack: Vec<ItemId> = roots.into_iter().collect();
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            self.describe(id);
            if let Some(done) = self.described.get(&id) {
                stack.extend(done.deps.iter().copied());
            }
        }
    }

    fn describe(&mut self, id: ItemId) {
        if self.described.contains_key(&id) {
            return;
        }
        let Some(path) = self.index.item_path(id) else {
            return;
        };
        let path = path.join("::");
        let item = self.index.item(id).clone();
        let (kind, generics, attrs, vis) = match &item {
            Item::Struct(item) => ("struct", &item.generics, &item.attrs, &item.vis),
            Item::Enum(item) => ("enum", &item.generics, &item.attrs, &item.vis),
            Item::Union(item) => ("union", &item.generics, &item.attrs, &item.vis),
            _ => return,
        };
        let mut canon = Canon::new(
            &mut *self.index,
            &mut self.unresolved,
            id.module,
            names(generics),
        );
        let mut text = format!("{kind} {path}{}", generic_list(generics));
        for repr in attrs.iter().filter(|attr| attr.path().is_ident("repr")) {
            text.push(' ');
            text.push_str(&print(repr.meta.to_token_stream()));
        }
        text.push('\n');
        match &item {
            Item::Struct(item) => write_fields(&mut canon, item.fields.iter(), "  ", &mut text),
            Item::Union(item) => {
                write_fields(&mut canon, item.fields.named.iter(), "  ", &mut text)
            }
            Item::Enum(item) => {
                for variant in &item.variants {
                    text.push_str(&format!(
                        "  {}{}",
                        cfg_prefix(&variant.attrs),
                        variant.ident
                    ));
                    if let Some((_, discriminant)) = &variant.discriminant {
                        text.push_str(&format!(" = {}", print(discriminant.to_token_stream())));
                    }
                    text.push('\n');
                    write_fields(&mut canon, variant.fields.iter(), "    ", &mut text);
                }
            }
            _ => {}
        }
        let deps: Vec<ItemId> = canon.reach.into_iter().collect();
        let fingerprint = crate::functions::sha256(text.as_bytes());
        let visibility = visibility(vis);
        let field_visibilities = field_visibilities(&item);
        let access: String = field_visibilities
            .iter()
            .map(|(label, vis)| format!("\n{label}={vis}"))
            .collect();
        let identity = crate::functions::sha256(format!("{text}{visibility}{access}").as_bytes());
        let mut key = path.clone();
        let mut copy = 1;
        while self.taken.get(&key).is_some_and(|taken| *taken != identity) {
            copy += 1;
            key = format!("{path}#{copy}");
        }
        self.taken.insert(key.clone(), identity);
        self.described.insert(
            id,
            Described {
                key,
                kind: kind.to_owned(),
                fingerprint,
                definition: text,
                visibility,
                field_visibilities,
                deps,
            },
        );
    }
}

fn write_fields<'f>(
    canon: &mut Canon<'_, '_>,
    fields: impl Iterator<Item = &'f syn::Field>,
    indent: &str,
    text: &mut String,
) {
    for (position, field) in fields.enumerate() {
        let mut ty = field.ty.clone();
        canon.visit_type_mut(&mut ty);
        text.push_str(&format!(
            "{indent}{}: {}\n",
            field_label(field, position),
            print(ty.to_token_stream())
        ));
    }
}

/// A field's name or position, after its `#[cfg]` attributes.
fn field_label(field: &syn::Field, position: usize) -> String {
    let name = field
        .ident
        .as_ref()
        .map_or_else(|| position.to_string(), ToString::to_string);
    format!("{}{name}", cfg_prefix(&field.attrs))
}

/// `pub`, `pub(crate)`, `pub(in path)` as written, or `private` for none.
fn visibility(vis: &syn::Visibility) -> String {
    match vis {
        syn::Visibility::Inherited => "private".to_owned(),
        _ => print(vis.to_token_stream()),
    }
}

/// The visibility of each field of a struct or union, by label; empty for an enum.
fn field_visibilities(item: &Item) -> BTreeMap<String, String> {
    let fields: Vec<&syn::Field> = match item {
        Item::Struct(item) => item.fields.iter().collect(),
        Item::Union(item) => item.fields.named.iter().collect(),
        _ => Vec::new(),
    };
    fields
        .into_iter()
        .enumerate()
        .map(|(position, field)| (field_label(field, position), visibility(&field.vis)))
        .collect()
}

/// The `#[cfg]` attributes of a field or variant, each followed by a space.
fn cfg_prefix(attrs: &[syn::Attribute]) -> String {
    attrs
        .iter()
        .filter(|attr| attr.path().is_ident("cfg"))
        .map(|attr| format!("{} ", print(attr.to_token_stream())))
        .collect()
}

/// The type and const parameter names of `generics`.
fn names(generics: &syn::Generics) -> Vec<String> {
    generics
        .params
        .iter()
        .filter_map(|param| match param {
            syn::GenericParam::Type(param) => Some(param.ident.to_string()),
            syn::GenericParam::Const(param) => Some(param.ident.to_string()),
            syn::GenericParam::Lifetime(_) => None,
        })
        .collect()
}

/// `<T, const N: usize>`: the parameters that shape a layout, lifetimes left out.
fn generic_list(generics: &syn::Generics) -> String {
    let list: Vec<String> = generics
        .params
        .iter()
        .filter_map(|param| match param {
            syn::GenericParam::Type(param) => Some(param.ident.to_string()),
            syn::GenericParam::Const(param) => Some(format!(
                "const {}: {}",
                param.ident,
                print(param.ty.to_token_stream())
            )),
            syn::GenericParam::Lifetime(_) => None,
        })
        .collect();
    if list.is_empty() {
        String::new()
    } else {
        format!("<{}>", list.join(", "))
    }
}

/// The type a method's key names as its owner, or none for a free function.
fn owner_type(key: &str, module: &str) -> Option<Type> {
    let target = crate::patch::target_path(key)?;
    let name = match target.qualified {
        Some((_, ty, _)) => ty,
        None => {
            if target.front == module {
                return None;
            }
            match target.front.strip_prefix(&format!("{module}::")) {
                Some(rest) => rest.to_owned(),
                None => target.front.rsplit("::").next()?.to_owned(),
            }
        }
    };
    syn::parse_str(&name).ok()
}

fn path_type(path: &[String], arguments: syn::PathArguments) -> Type {
    let mut segments: syn::punctuated::Punctuated<syn::PathSegment, syn::Token![::]> =
        Default::default();
    for (position, name) in path.iter().enumerate() {
        let ident = syn::parse_str::<syn::Ident>(name)
            .unwrap_or_else(|_| syn::Ident::new("invalid", proc_macro2::Span::call_site()));
        let mut segment = syn::PathSegment::from(ident);
        if position + 1 == path.len() {
            segment.arguments = arguments.clone();
        }
        segments.push(segment);
    }
    Type::Path(syn::TypePath {
        qself: None,
        path: syn::Path {
            leading_colon: None,
            segments,
        },
    })
}

fn shorten(path: Vec<String>) -> Vec<String> {
    match path.first() {
        Some(first) if STD.contains(&first.as_str()) => path.last().cloned().into_iter().collect(),
        _ => path,
    }
}

/// Rewrites every path of a type to the canonical path of its definition, expands aliases, and erases lifetimes.
struct Canon<'c, 'a> {
    index: &'c mut Index<'a>,
    unresolved: &'c mut BTreeSet<String>,
    module: usize,
    params: Vec<String>,
    owner: Option<Type>,
    owner_reach: HashSet<ItemId>,
    reach: HashSet<ItemId>,
    active: Vec<ItemId>,
}

impl<'c, 'a> Canon<'c, 'a> {
    fn new(
        index: &'c mut Index<'a>,
        unresolved: &'c mut BTreeSet<String>,
        module: usize,
        params: Vec<String>,
    ) -> Self {
        Self {
            index,
            unresolved,
            module,
            params,
            owner: None,
            owner_reach: HashSet::new(),
            reach: HashSet::new(),
            active: Vec::new(),
        }
    }

    fn resolve(&mut self, ty: &syn::TypePath) -> Option<Type> {
        if ty.qself.is_some() || ty.path.leading_colon.is_some() {
            return None;
        }
        let segments: Vec<String> = ty
            .path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect();
        let first = segments.first()?.clone();
        if first == "Self" {
            if segments.len() != 1 {
                return None;
            }
            let owner = self.owner.clone()?;
            self.reach.extend(self.owner_reach.iter().copied());
            return Some(owner);
        }
        if self.params.contains(&first) {
            return None;
        }
        let arguments = ty
            .path
            .segments
            .last()
            .map(|segment| segment.arguments.clone())
            .unwrap_or(syn::PathArguments::None);
        match self.index.resolve_type_path(self.module, &segments) {
            Ok(Found::Item(id)) => self.definition(id, arguments),
            Ok(Found::External { path, .. }) => Some(path_type(&shorten(path), arguments)),
            Ok(Found::Module(_)) | Err(_) => {
                if !(segments.len() == 1 && KNOWN.contains(&first.as_str())) {
                    self.unresolved.insert(segments.join("::"));
                }
                None
            }
        }
    }

    fn definition(&mut self, id: ItemId, arguments: syn::PathArguments) -> Option<Type> {
        let alias = match self.index.item(id) {
            Item::Struct(_) | Item::Enum(_) | Item::Union(_) => None,
            Item::Type(alias) => Some(alias.clone()),
            _ => return None,
        };
        let Some(alias) = alias else {
            let path = self.index.item_path(id)?;
            self.reach.insert(id);
            return Some(path_type(&path, arguments));
        };
        self.expand(id, alias, arguments)
    }

    /// The alias's target canonicalized in the alias's own module, then given the supplied arguments.
    fn expand(
        &mut self,
        id: ItemId,
        alias: syn::ItemType,
        arguments: syn::PathArguments,
    ) -> Option<Type> {
        if self.active.contains(&id) {
            self.unresolved
                .insert(format!("recursive alias {}", alias.ident));
            return None;
        }
        let supplied: Vec<Type> = match &arguments {
            syn::PathArguments::AngleBracketed(list) => list
                .args
                .iter()
                .filter_map(|argument| match argument {
                    syn::GenericArgument::Type(ty) => Some(ty.clone()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        let mut supplied = supplied.into_iter();
        let mut values = HashMap::new();
        let mut defaults = Vec::new();
        for param in &alias.generics.params {
            if let syn::GenericParam::Type(param) = param {
                let name = param.ident.to_string();
                match (supplied.next(), &param.default) {
                    (Some(value), _) => {
                        values.insert(name, value);
                    }
                    (None, Some(default)) => defaults.push((name, default.clone())),
                    (None, None) => {}
                }
            }
        }
        self.active.push(id);
        let module = std::mem::replace(&mut self.module, id.module);
        let params = std::mem::replace(&mut self.params, names(&alias.generics));
        let owner = self.owner.take();
        let mut target = (*alias.ty).clone();
        self.visit_type_mut(&mut target);
        // A default is written in the alias's module: it takes the same traversal as the target.
        for (name, mut default) in defaults {
            self.visit_type_mut(&mut default);
            values.insert(name, default);
        }
        self.module = module;
        self.params = params;
        self.owner = owner;
        self.active.pop();
        if !values.is_empty() {
            Subst(&values).visit_type_mut(&mut target);
        }
        Some(target)
    }

    fn rewrite_trait(&mut self, path: &mut syn::Path) {
        if path.leading_colon.is_some() {
            return;
        }
        let segments: Vec<String> = path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect();
        let Some(first) = segments.first() else {
            return;
        };
        if first == "Self" || self.params.contains(first) {
            return;
        }
        let arguments = path
            .segments
            .last()
            .map(|segment| segment.arguments.clone())
            .unwrap_or(syn::PathArguments::None);
        let written = match self.index.resolve_type_path(self.module, &segments) {
            Ok(Found::Item(id)) => self.index.item_path(id),
            Ok(Found::External { path, .. }) => Some(shorten(path)),
            Ok(Found::Module(_)) | Err(_) => None,
        };
        if let Some(written) = written
            && let Type::Path(rewritten) = path_type(&written, arguments)
        {
            *path = rewritten.path;
        }
    }
}

impl VisitMut for Canon<'_, '_> {
    fn visit_type_mut(&mut self, ty: &mut Type) {
        syn::visit_mut::visit_type_mut(self, ty);
        let Type::Path(path) = &*ty else {
            return;
        };
        let replacement = self.resolve(path);
        if let Some(replacement) = replacement {
            *ty = replacement;
        }
    }

    fn visit_type_reference_mut(&mut self, ty: &mut syn::TypeReference) {
        ty.lifetime = None;
        syn::visit_mut::visit_type_reference_mut(self, ty);
    }

    fn visit_path_segment_mut(&mut self, segment: &mut syn::PathSegment) {
        syn::visit_mut::visit_path_segment_mut(self, segment);
        if let syn::PathArguments::AngleBracketed(list) = &mut segment.arguments {
            list.args = std::mem::take(&mut list.args)
                .into_iter()
                .filter(|argument| !matches!(argument, syn::GenericArgument::Lifetime(_)))
                .collect();
            if list.args.is_empty() {
                segment.arguments = syn::PathArguments::None;
            }
        }
    }

    fn visit_type_trait_object_mut(&mut self, ty: &mut syn::TypeTraitObject) {
        ty.bounds = std::mem::take(&mut ty.bounds)
            .into_iter()
            .filter(|bound| !matches!(bound, syn::TypeParamBound::Lifetime(_)))
            .collect();
        syn::visit_mut::visit_type_trait_object_mut(self, ty);
    }

    fn visit_trait_bound_mut(&mut self, bound: &mut syn::TraitBound) {
        syn::visit_mut::visit_trait_bound_mut(self, bound);
        self.rewrite_trait(&mut bound.path);
    }
}

/// Replaces single-segment type paths named by an alias parameter with the supplied argument.
struct Subst<'m>(&'m HashMap<String, Type>);

impl VisitMut for Subst<'_> {
    fn visit_type_mut(&mut self, ty: &mut Type) {
        let replacement = match &*ty {
            Type::Path(path)
                if path.qself.is_none()
                    && path.path.leading_colon.is_none()
                    && path.path.segments.len() == 1
                    && matches!(path.path.segments[0].arguments, syn::PathArguments::None) =>
            {
                self.0
                    .get(&path.path.segments[0].ident.to_string())
                    .cloned()
            }
            _ => None,
        };
        match replacement {
            Some(replacement) => *ty = replacement,
            None => syn::visit_mut::visit_type_mut(self, ty),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::functions::CrateModules;
    use std::fs;

    const FUNCTIONS: &[&str] = &[
        "pub fn tick(cx: &mut Cx, out: &mut Events) -> bool { true }",
        "    pub fn push(&mut self, event: MobEvent) {}",
        "pub fn lost(thing: &Missing) {}",
        "pub fn direct(out: &mut Vec<MobEvent>, pos: Option<Pos>, kind: Result<Kind, MobEvent>) {}",
        "pub fn defaulted(list: Defaulted) {}",
        "pub fn hide(thing: Hidden) {}",
    ];

    fn library(extra_field: &str, item_vis: &str, field_vis: &str) -> String {
        format!(
            "pub struct Cx {{ pub events: Vec<MobEvent>, pub pos: Pos, pub kind: Kind }}\n\
             pub enum MobEvent {{ Spawn(u32), Hurt {{ amount: f32 }} }}\n\
             #[repr(C)] pub struct Pos {{ pub x: f32,{extra_field} pub next: Option<Box<Pos>> }}\n\
             #[repr(u8)] pub enum Kind {{ A = 1, B = 5 }}\n\
             {item_vis}struct Hidden {{ {field_vis}id: u32, pub tag: u8 }}\n\
             pub type Events = Vec<MobEvent>;\n\
             pub type Defaulted<T = Kind> = Vec<T>;\n\
             {}\n\
             impl Cx {{\n{}\n}}\n\
             {}\n{}\n{}\n{}\n",
            FUNCTIONS[0], FUNCTIONS[1], FUNCTIONS[2], FUNCTIONS[3], FUNCTIONS[4], FUNCTIONS[5]
        )
    }

    fn export(extra_field: &str) -> ReplaceableAbi {
        export_with(extra_field, "pub ", "pub ")
    }

    fn export_with(extra_field: &str, item_vis: &str, field_vis: &str) -> ReplaceableAbi {
        let tree = tempfile::tempdir().unwrap();
        let file = "crates/fixture/src/lib.rs";
        let path = tree.path().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text = library(extra_field, item_vis, field_vis);
        fs::write(&path, &text).unwrap();
        let mut functions = FunctionIndex::default();
        functions.crates.insert(
            "fixture".into(),
            CrateModules {
                library: "fixture".into(),
                modules: BTreeMap::new(),
            },
        );
        for (key, source) in [
            ("fixture::tick", FUNCTIONS[0]),
            ("fixture::Cx::push", FUNCTIONS[1].trim_start()),
            ("fixture::lost", FUNCTIONS[2]),
            ("fixture::direct", FUNCTIONS[3]),
            ("fixture::defaulted", FUNCTIONS[4]),
            ("fixture::hide", FUNCTIONS[5]),
        ] {
            let start = text.find(source).unwrap();
            functions.functions.insert(
                key.into(),
                Function {
                    module: "fixture".into(),
                    file: file.into(),
                    span: [start, start + source.len()],
                    signature_hash: String::new(),
                    sha256: String::new(),
                    digests: None,
                    trait_binding: None,
                },
            );
        }
        let mut index = Index::new(tree.path(), &[], &[]);
        index.add_crate("fixture", "crates/fixture/src");
        collect(tree.path(), &functions, &mut index).unwrap()
    }

    #[test]
    fn a_slot_reaches_the_types_behind_its_aliases_references_and_receiver() {
        let abi = export("");
        let tick = &abi.slots["fixture::tick"];
        assert_eq!(
            tick.signature,
            "fn(&mut fixture::Cx, &mut Vec<fixture::MobEvent>) -> bool"
        );
        assert_eq!(tick.uses, ["fixture::Cx", "fixture::MobEvent"]);
        let push = &abi.slots["fixture::Cx::push"];
        assert_eq!(push.signature, "fn(&mut fixture::Cx, fixture::MobEvent)");
        assert_eq!(
            abi.types.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "fixture::Cx",
                "fixture::Hidden",
                "fixture::Kind",
                "fixture::MobEvent",
                "fixture::Pos"
            ]
        );
        assert_eq!(
            abi.types["fixture::Cx"].uses,
            ["fixture::Kind", "fixture::MobEvent", "fixture::Pos"]
        );
    }

    #[test]
    fn generic_arguments_and_alias_defaults_are_normalized_and_reached() {
        let abi = export("");
        let direct = &abi.slots["fixture::direct"];
        assert_eq!(
            direct.signature,
            "fn(&mut Vec<fixture::MobEvent>, Option<fixture::Pos>, Result<fixture::Kind, fixture::MobEvent>)"
        );
        assert_eq!(
            direct.uses,
            ["fixture::Kind", "fixture::MobEvent", "fixture::Pos"]
        );
        let defaulted = &abi.slots["fixture::defaulted"];
        assert_eq!(defaulted.signature, "fn(Vec<fixture::Kind>)");
        assert_eq!(defaulted.uses, ["fixture::Kind"]);
    }

    #[test]
    fn a_definition_records_repr_fields_variants_and_discriminants() {
        let abi = export("");
        let pos = &abi.types["fixture::Pos"].definition;
        assert!(pos.starts_with("struct fixture::Pos repr(C)\n"), "{pos}");
        assert!(
            pos.contains("  x: f32\n  next: Option<Box<fixture::Pos>>\n"),
            "{pos}"
        );
        let kind = &abi.types["fixture::Kind"].definition;
        assert!(
            kind.contains("repr(u8)") && kind.contains("  A = 1\n  B = 5\n"),
            "{kind}"
        );
        let event = &abi.types["fixture::MobEvent"].definition;
        assert!(
            event.contains("  Spawn\n    0: u32\n  Hurt\n    amount: f32\n"),
            "{event}"
        );
    }

    #[test]
    fn a_cycle_is_described_once_and_points_at_itself() {
        let abi = export("");
        assert_eq!(abi.types["fixture::Pos"].uses, ["fixture::Pos"]);
    }

    #[test]
    fn a_changed_reached_type_moves_its_fingerprint_and_leaves_the_signature() {
        let before = export("");
        let after = export(" pub y: f32,");
        for key in ["fixture::tick", "fixture::Cx::push"] {
            assert_eq!(before.slots[key].signature, after.slots[key].signature);
        }
        assert_ne!(
            before.types["fixture::Pos"].fingerprint,
            after.types["fixture::Pos"].fingerprint
        );
        assert_eq!(
            before.types["fixture::MobEvent"].fingerprint,
            after.types["fixture::MobEvent"].fingerprint
        );
    }

    #[test]
    fn a_non_public_parameter_type_is_reached_with_its_visibilities() {
        let abi = export_with("", "pub(crate) ", "");
        let hide = &abi.slots["fixture::hide"];
        assert_eq!(hide.signature, "fn(fixture::Hidden)");
        assert_eq!(hide.uses, ["fixture::Hidden"]);
        assert_eq!(
            hide.param_visibilities,
            [ParamVisibility {
                param: "0".into(),
                types: BTreeMap::from([("fixture::Hidden".into(), "pub(crate)".into())]),
            }]
        );
        let hidden = &abi.types["fixture::Hidden"];
        assert_eq!(hidden.visibility, "pub(crate)");
        assert_eq!(hidden.field_visibilities["id"], "private");
        assert_eq!(hidden.field_visibilities["tag"], "pub");
        let pos = &abi.types["fixture::Pos"];
        assert_eq!(pos.visibility, "pub");
        assert_eq!(pos.field_visibilities["next"], "pub");
        assert!(abi.types["fixture::MobEvent"].field_visibilities.is_empty());
    }

    #[test]
    fn a_visibility_only_change_moves_the_export_and_leaves_signature_and_layout() {
        let before = export_with("", "pub ", "pub ");
        let cases = [
            ("pub(crate) ", "pub "),
            ("pub ", ""),
            ("pub(in crate) ", "pub(crate) "),
        ];
        for (item_vis, field_vis) in cases {
            let after = export_with("", item_vis, field_vis);
            let (old, new) = (
                &before.slots["fixture::hide"],
                &after.slots["fixture::hide"],
            );
            assert_eq!((&old.signature, &old.uses), (&new.signature, &new.uses));
            let (old, new) = (
                &before.types["fixture::Hidden"],
                &after.types["fixture::Hidden"],
            );
            assert_eq!(old.fingerprint, new.fingerprint);
            assert_eq!(old.definition, new.definition);
            assert_ne!(old, new, "{item_vis:?} {field_vis:?}");
            assert_ne!(before.to_json(), after.to_json());
        }
        let item_only = export_with("", "pub(crate) ", "pub ");
        assert_ne!(
            before.slots["fixture::hide"].param_visibilities,
            item_only.slots["fixture::hide"].param_visibilities
        );
    }

    #[test]
    fn an_older_export_without_visibilities_still_reads() {
        let json = r#"{"schema":1,"slots":{},"types":{"a::T":{"kind":"struct","fingerprint":"f","definition":"d","uses":[]}},"unresolved":[]}"#;
        let parsed: ReplaceableAbi = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.types["a::T"].visibility, "");
        assert!(parsed.types["a::T"].field_visibilities.is_empty());
    }

    #[test]
    fn an_unresolved_path_stays_in_the_signature_and_is_listed() {
        let abi = export("");
        assert_eq!(abi.slots["fixture::lost"].signature, "fn(&Missing)");
        assert_eq!(abi.unresolved, ["Missing"]);
    }

    #[test]
    fn the_export_is_stable_json_with_its_schema() {
        let first = export("").to_json();
        assert_eq!(first, export("").to_json());
        let parsed: ReplaceableAbi = serde_json::from_str(&first).unwrap();
        assert_eq!(parsed.schema, SCHEMA);
        assert_eq!(parsed.to_json(), first);
    }
}
