//! Content-root condition selection through the owning reload snapshot.
use super::*;

/// A tag file's `key` list (`values`, `remove`); empty where it has none.
pub(super) fn tag_list<'a>(tag: &'a J, key: &str) -> &'a [J] {
    match tag.get(key) {
        Some(J::Arr(list)) => list,
        _ => &[],
    }
}

/// A tag file's accepted values with `more` appended (no repeats), and
/// `remove` after its own `remove` entries (NeoForge's tag `remove` list).
/// The mods' layers of one tag, in load order: each layer's `values` and,
/// after them, its `remove` entries (`TagLoader`: a file adds, then removes).
pub(super) struct TagLayers<'a> {
    pub(super) values: &'a [J],
    pub(super) remove: &'a [J],
}

/// `vanilla`'s tag file over what the mods made of it: the mods' layers join
/// its `values` as ordered entries, a removal carried as `{"id": ..., "remove":
/// true}` (`TagLoader.EntryWithSource.remove`), so the folder walks adds and
/// removals in the mods' load order instead of all adds before all removals.
pub(super) fn merge_tag(
    text: Option<&str>,
    layers: &[TagLayers<'_>],
    replaced: bool,
    what: &str,
    _conditions: &sunrise_world::conditions::LoadConditions,
) -> Result<String> {
    let mut doc = match text {
        Some(t) => serde_json::from_str(t).map_err(|e| format!("{what}: {e}"))?,
        None => {
            let mut fields = Vec::new();
            if replaced {
                fields.push(("replace".into(), J::Bool(true)));
            }
            fields.push(("values".into(), J::Arr(Vec::new())));
            J::Obj(fields)
        }
    };
    // Tags do not evaluate load conditions, NeoForge's or Fabric's.
    doc.remove(sunrise_world::conditions::NEOFORGE_KEY);
    doc.remove(sunrise_world::conditions::FABRIC_KEY);
    // The vanilla file's own `remove` entries apply right after its values,
    // before the mods' layers: they join `values` as removal objects.
    let vanilla_remove = match doc.get("remove") {
        Some(J::Arr(remove)) => Some(remove.clone()),
        _ => None,
    };
    doc.remove("remove");
    let Some(J::Arr(values)) = doc.get_mut("values") else {
        return Err(format!("{what}: no values").into());
    };
    if let Some(remove) = vanilla_remove {
        for r in &remove {
            let removal = match r {
                J::Str(id) => J::Obj(vec![
                    ("id".into(), J::Str(id.clone())),
                    ("remove".into(), J::Bool(true)),
                ]),
                other => {
                    let mut entry = other.clone();
                    entry.set("remove", J::Bool(true));
                    entry
                }
            };
            values.push(removal);
        }
    }
    for layer in layers {
        for v in layer.values {
            values.push(v.clone());
        }
        for r in layer.remove {
            let removal = match r {
                J::Str(id) => J::Obj(vec![
                    ("id".into(), J::Str(id.clone())),
                    ("remove".into(), J::Bool(true)),
                ]),
                other => {
                    let mut entry = other.clone();
                    entry.set("remove", J::Bool(true));
                    entry
                }
            };
            values.push(removal);
        }
    }
    Ok(serde_json::to_string_pretty(&doc)?)
}

/// What the mods do to one tag file, in load order (a data pack's
/// TagLoader): each adds its values, and one that replaces the tag first
/// drops vanilla's entries and the mods' before it.
#[derive(Default)]
pub(super) struct TagMerge {
    /// A mod replaced the tag: vanilla's entries are left out.
    pub(super) replaced: bool,
    /// The mods whose values are in `values`.
    pub(super) mods: Vec<String>,
    /// Each mod file's additions and, after them, its removals, in load
    /// order (`TagLoader`: one file adds its values, then its `remove`
    /// entries apply). A replace drops the layers below it.
    pub(super) layers: Vec<(Vec<J>, Vec<J>)>,
}

impl TagMerge {
    /// Adds one mod's tag file. A replace that drops entries (vanilla's in a
    /// `shared` tag, one not in the mod's namespaces, or other mods') warns.
    pub(super) fn add(
        &mut self,
        id: &str,
        file: &str,
        replace: bool,
        shared: bool,
        values: &[J],
    ) -> Option<String> {
        let mut warning = None;
        if replace {
            let mut dropped: Vec<String> = Vec::new();
            if shared && !self.replaced {
                dropped.push("vanilla's entries".into());
            }
            if !self.mods.is_empty() {
                dropped.push(format!("those of {}", self.mods.join(", ")));
            }
            if !dropped.is_empty() {
                warning = Some(format!(
                    "mod {id} replaces {file}: {} are left out, as a data pack's replace \
                     does; the mods after it in load order still add to it",
                    dropped.join(" and ")
                ));
            }
            self.replaced = true;
            self.mods.clear();
            self.layers.clear();
        }
        if !self.mods.iter().any(|m| m == id) {
            self.mods.push(id.to_owned());
        }
        self.layers.push((values.to_vec(), Vec::new()));
        warning
    }

    /// The layers' entries for [`merge_tag`].
    pub(super) fn layers(&self) -> Vec<TagLayers<'_>> {
        self.layers
            .iter()
            .map(|(values, remove)| TagLayers { values, remove })
            .collect()
    }
}

/// Refuse two mods that claim the same resource namespace.
fn check_namespace_clashes(mods: &[ContentMod]) -> Result<()> {
    for (i, a) in mods.iter().enumerate() {
        for b in &mods[..i] {
            let (b, a) = (
                (b.id.as_str(), b.content.namespaces.as_slice()),
                (a.id.as_str(), a.content.namespaces.as_slice()),
            );
            if let Some(e) = sunrise_mod_package::content::clash(b, a) {
                return Err(e.into());
            }
        }
    }
    Ok(())
}

/// Whether `m` contributes registry entries, jars, or `data/` files that require
/// rebuilding the vanilla registry/data tables. Passive `assets/` files (such as
/// translations and textures) never enter the registry or data tables and are
/// layered directly from each mod's source by `resolved_resources_with`
/// (matching vanilla `ReloadableResourceManager` vs `MinecraftServer.reloadResources`).
fn contributes_tables_or_data(m: &ContentMod) -> bool {
    !m.jars.is_empty()
        || !m.content.blocks.is_empty()
        || !m.content.items.is_empty()
        || !m.content.effects.is_empty()
        || !m.content.fluids.is_empty()
        || !m.content.entity_types.is_empty()
        || !m.content.menu_types.is_empty()
        || !m.content.creative_tabs.is_empty()
        || !m.content.block_entity_types.is_empty()
        || m.content.files.iter().any(|file| file.starts_with("data/"))
}

/// Build generated tables using the owning load's registered condition snapshot.
/// Refuse invalid conditions before publishing the generated root.
pub fn build_with_conditions(
    base: &Path,
    jar_store: &Path,
    mods: &[ContentMod],
    out: &Path,
    inventory: &sunrise_mod_package::enabled::EnabledMods,
    conditions: &sunrise_world::conditions::LoadConditions,
) -> Result<Vec<String>> {
    // Two mods owning one namespace would mix their files.
    check_namespace_clashes(mods)?;
    // The overlay links to the base: a relative base would leave them dangling, and a
    // link through a game folder's own link to the resources would not outlive that folder.
    let base = &real_base(base)?;
    let loaded = load_layers(jar_store, mods)?;
    let plan = Plan::new(base, mods)?;
    // Publish the completed tables as one generation. Passive asset layers
    // retain their original sources instead of being written into this tree.
    let tables_root = out.with_file_name(format!(
        "{}-tables",
        out.file_name().unwrap_or_default().to_string_lossy()
    ));
    let _staging = super::root_lifetime::StagingRoot(tables_root.clone());
    let overlay = Overlay::new(base, &tables_root)?;
    let jobs = table_jobs(base, &overlay)?;
    tables(base, &plan, &overlay, &jobs)?;
    // Mod files, and every tag addition gathered per tag file.
    let mut tags: BTreeMap<String, TagMerge> = BTreeMap::new(); // LOOKUP
    let mut warnings = Vec::new();
    let mut worldgen: BTreeMap<&str, Vec<(String, String)>> = BTreeMap::new(); // LOOKUP
    let mut additions: BTreeMap<&str, Vec<Addition>> = BTreeMap::new(); // LOOKUP
    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    enum ModifierKey {
        Structure(String),
        Biome(String, String),
    }
    let mut modifier_files = BTreeMap::new(); // LOOKUP
    let mut modifier_order = 0;
    let mut worldgen_files = BTreeMap::new(); // LOOKUP
    let mut worldgen_order = 0;
    // Damage type and enchantment definitions by file: a later layer's file wins, as in a pack stack.
    let mut registry_files = BTreeMap::new(); // LOOKUP
    let mut namespaces: std::collections::BTreeSet<String> = mods // LOOKUP
        .iter()
        .flat_map(|m| m.content.namespaces.iter().cloned()) // ORDER-FREE: collected into a BTreeSet
        .collect();
    for group in &loaded {
        let m = group.source;
        let declarations = format!("data/{}/sunrise/", m.id);
        for layer in &group.layers {
            if let Some(jar) = layer.jar {
                for name in layer.data.list("assets/").into_iter().filter(|name| {
                    !sunrise_level::pack_meta::merge_stacks(name) && m.content.files.contains(name)
                }) {
                    warnings.push(format!(
                        "mod {}: jar {} also provides {name}; the mod's own file wins",
                        m.id,
                        jar.id()
                    ));
                }
            }
            for file in layer.data.list("data/") {
                if let Some((namespace, _)) = file
                    .strip_prefix("data/")
                    .and_then(|rest| rest.split_once('/'))
                {
                    namespaces.insert(namespace.to_owned());
                }
                if tag_file(&file).is_none() {
                    if file.starts_with(&declarations) {
                        continue;
                    }
                    let key = if structures::is_modifier(&file) {
                        Some((ModifierKey::Structure(file.clone()), true))
                    } else {
                        biomes::modifier_key(&file).map(|(namespace, path)| {
                            (
                                ModifierKey::Biome(namespace.to_owned(), path.to_owned()),
                                false,
                            )
                        })
                    };
                    if let Some((key, structure)) = key {
                        // Registry JSON has one winning source; don't even read a loser.
                        modifier_files.insert(key, (modifier_order, file, &m.id, layer, structure));
                        modifier_order += 1;
                        continue;
                    }
                    if let Some((bundle, id)) = worldgen_entry(&file) {
                        worldgen_files.insert(file, (worldgen_order, &m.id, layer, bundle, id));
                        worldgen_order += 1;
                        continue;
                    }
                    if let Some(registry) = RootRegistry::of(&file) {
                        registry_files.insert(file, (&m.id, layer, registry));
                    }
                    continue;
                }
                let bytes = layer.data.read(&file).ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("{}: {file}", layer.data.id),
                    )
                })?;
                let doc: J = serde_json::from_slice(&bytes).map_err(|e| format!("{file}: {e}"))?;
                let Some(J::Arr(values)) = doc.get("values") else {
                    return Err(format!("{}: {file}: no values", m.id).into());
                };
                let replace = doc.get("replace") == Some(&J::Bool(true));
                let ns = file.split('/').nth(1).unwrap_or_default();
                let shared = !m.content.namespaces.iter().any(|n| n == ns); // ORDER-FREE: any
                let merge = tags.entry(file.clone()).or_default();
                warnings.extend(merge.add(&m.id, &file, replace, shared, values));
                if let Some((_, remove)) = merge.layers.last_mut() {
                    remove.extend(tag_list(&doc, "remove").iter().cloned());
                }
            }
        }
    }
    // Bind static-layer registries and enabled mods' collected tag layers once before
    // evaluating content-mod damage_type, modifier, and worldgen winners (`ConditionalOps`).
    let mut mod_tag_files: Vec<(String, Vec<Vec<u8>>)> = Vec::new();
    // ORDER-FREE: sorted keys
    for (file, merge) in &tags {
        let Some((ns, rel)) = tag_file(file) else {
            continue;
        };
        let layers: Vec<_> = merge
            .layers
            .iter()
            .map(|(values, remove)| TagLayers { values, remove })
            .collect();
        let merged = merge_tag(None, &layers, merge.replaced, file, conditions)?;
        mod_tag_files.push((format!("tags/{ns}:{rel}"), vec![merged.into_bytes()]));
    }
    let mod_tag_overlay = sunrise_world::loot::PackOverlay {
        conditions,
        files: &mod_tag_files,
        ..sunrise_world::loot::PackOverlay::default()
    };
    let static_view = crate::lan::data::bind_static_layer(
        &tables_root,
        &mod_tag_overlay,
        std::iter::empty::<(&str, std::iter::Empty<(&str, bool)>)>(),
    )?;
    let bound_conditions =
        static_view.apply_to(&conditions.clone().with_features(["minecraft:vanilla"]));
    let conditions = &bound_conditions;

    // ORDER-FREE: sorted keys
    for (file, (owner, layer, registry)) in &registry_files {
        let target = registry.target(file);
        let left_out = "left out of the content root; the world's registry load reports it";
        let Some(bytes) = layer.data.read(file) else {
            warnings.push(format!("mod {owner}: {file}: unreadable; {left_out}"));
            continue;
        };
        let doc: serde_json::Value = match serde_json::from_slice(&bytes) {
            Ok(doc) => doc,
            Err(e) => {
                warnings.push(format!("mod {owner}: {file}: {e}; {left_out}"));
                continue;
            }
        };
        if !conditions.allows_file(&doc, file) {
            // A condition-false override hides the base's entry, as the world load's tombstone does.
            if matches!(registry, RootRegistry::Enchantment) {
                overlay.write(&target, crate::enchant::ROOT_ONLY_TOMBSTONE)?;
            }
            continue;
        }
        match without_conditions(&bytes, owner, file) {
            Ok(payload) => overlay.write(&target, &payload)?,
            Err(e) => warnings.push(format!("{e}; {left_out}")),
        }
    }
    let mut winners: Vec<_> = modifier_files.into_values().collect(); // ORDER-FREE: sorted by unique order below
    winners.sort_by_key(|(order, ..)| *order);
    let mut accepted = Vec::new();
    for (_, file, owner, layer, structure) in winners {
        let bytes = layer
            .data
            .read(&file)
            .ok_or_else(|| format!("mod {owner}: {file}: unreadable"))?;
        let text = String::from_utf8(bytes).map_err(|e| format!("{file}: {e}"))?;
        let doc = serde_json::from_str(&text).map_err(|e| format!("mod {owner}: {file}: {e}"))?;
        if conditions.allows_file(&doc, &file) {
            accepted.push((file, owner, text, structure));
        }
    }
    let mut worldgen_winners: Vec<_> = worldgen_files.into_iter().collect(); // ORDER-FREE: sorted by unique order below
    worldgen_winners.sort_by_key(|(_, (order, ..))| *order);
    let mut accepted_worldgen = Vec::new();
    for (file, (_, owner, layer, bundle, id)) in worldgen_winners {
        let bytes = layer
            .data
            .read(&file)
            .ok_or_else(|| format!("mod {owner}: {file}: unreadable"))?;
        let text = String::from_utf8(bytes).map_err(|e| format!("{file}: {e}"))?;
        let doc = serde_json::from_str(&text).map_err(|e| format!("mod {owner}: {file}: {e}"))?;
        if conditions.allows_file(&doc, &file) {
            accepted_worldgen.push((file, bundle, id, text));
        }
    }
    conditions.check_errors()?;
    for (file, bundle, id, text) in accepted_worldgen {
        let entries = worldgen.entry(bundle).or_default();
        match addition(bundle, &text).map_err(|e| format!("{file}: {e}"))? {
            Some(addition) => additions.entry(bundle).or_default().push(addition),
            None => entries.push((id, text)),
        }
    }
    let native = mod_api::__private::biome_modifier_declarations()
        .iter()
        .map(|decl| (&decl.mod_id, decl.file()))
        .collect::<Vec<_>>();
    biomes::check_registry(
        accepted
            .iter()
            .filter(|(_, _, _, structure)| !*structure)
            .map(|(file, owner, _, _)| (owner.as_str(), file.as_str()))
            .chain(
                native
                    .iter()
                    .map(|(owner, file)| (owner.as_str(), file.as_str())),
            ),
    )?;
    let builtin_sounds = biomes::load_sound_events(base);
    let registered_sound = |name: &str| {
        builtin_sounds
            .as_ref()
            .is_some_and(|b| biomes::registered_sound(b, name))
    };
    let mut modifiers = Vec::new();
    let mut modifier_sources = Vec::new();
    let mut structure_modifiers = Vec::new();
    for (file, owner, text, structure) in accepted {
        if structure {
            structure_modifiers.extend(structures::Modifier::read(
                owner,
                &file,
                &text,
                &mut warnings,
            )?);
        } else {
            modifiers.extend(biomes::Modifier::read(
                owner,
                &file,
                &text,
                &registered_sound,
                &mut warnings,
            )?);
            // No-op and unsupported serializers still occupy their accepted registry keys.
            modifier_sources.push([owner.clone(), file, text]);
        }
    }
    // A tag naming an id nobody registers fails as a whole in vanilla, and
    // carried-over mods name blocks left out or other mods' ids: such
    // entries are dropped instead, so the rest of the tag holds.
    let mod_biomes = worldgen
        .get(BIOMES)
        .into_iter()
        .flatten()
        .map(|(id, _)| id.clone());
    let known = Known::new(base, &plan, &tags, mod_biomes)?;
    // ORDER-FREE: sorted keys
    for (file, merge) in &mut tags {
        for (values, _) in &mut merge.layers {
            values.retain(|v| known.keeps(file, v, &mut warnings));
        }
    }
    let mut bundles: Vec<(&str, J)> = Vec::new();
    for name in TAG_BUNDLES {
        if base.join(name).exists() {
            bundles.push((name, read_json(&base.join(name))?));
        }
    }
    // ORDER-FREE: sorted keys
    for (file, merge) in &tags {
        let vanilla = fs::read_to_string(base.join(file))
            .ok()
            .filter(|_| !merge.replaced);
        overlay.write(
            file,
            merge_tag(
                vanilla.as_deref(),
                &merge.layers(),
                merge.replaced,
                file,
                conditions,
            )?
            .as_bytes(),
        )?;
        // data/<ns>/tags/block/<path>.json is the block tag <ns>:<path>.
        let Some((ns, path)) =
            tag_file(file).and_then(|(ns, rel)| Some((ns, rel.strip_prefix("block/")?)))
        else {
            continue;
        };
        let id = format!("{ns}:{path}");
        for (name, doc) in &mut bundles {
            let text = match doc.get(&id) {
                Some(J::Str(t)) if !merge.replaced => Some(t.clone()),
                _ => None,
            };
            let merged = merge_tag(
                text.as_deref(),
                &merge.layers(),
                merge.replaced,
                name,
                conditions,
            )?;
            doc.set(&id, J::Str(merged));
        }
    }
    for (name, doc) in &bundles {
        overlay.write(name, &serde_json::to_vec(doc)?)?;
    }
    // Biome tags, merged into the worldgen loader's bundle as block tags are.
    let biome_tags: Vec<(String, &TagMerge)> = tags
        .iter()
        .filter_map(|(file, merge)| {
            let (ns, rel) = tag_file(file)?;
            let path = rel.strip_prefix("worldgen/biome/")?;
            Some((format!("{ns}:{path}"), merge))
        })
        .collect();
    let mut biome_tag_doc = None;
    if !biome_tags.is_empty() && base.join(BIOME_TAGS).exists() {
        let mut doc = read_json(&base.join(BIOME_TAGS))?;
        for (id, merge) in biome_tags {
            let text = match doc.get(&id) {
                Some(J::Str(t)) if !merge.replaced => Some(t.clone()),
                _ => None,
            };
            let merged = merge_tag(
                text.as_deref(),
                &merge.layers(),
                merge.replaced,
                BIOME_TAGS,
                conditions,
            )?;
            doc.set(&id, J::Str(merged));
        }
        overlay.write(BIOME_TAGS, &serde_json::to_vec(&doc)?)?;
        biome_tag_doc = Some(doc);
    }
    // Structures and the pools, sets, processors and features they use, then
    // what mods add to sets, pools and lists, by priority, then in mod and
    // file order.
    let mut placed_doc = None;
    let mut biome_doc = None;
    // A mod's biomes follow vanilla's, by namespace then path.
    if let Some(entries) = worldgen.get_mut(BIOMES) {
        entries.sort_by(|a, b| a.0.split_once(':').cmp(&b.0.split_once(':')));
    }
    // ORDER-FREE: sorted keys
    for (bundle, entries) in &worldgen {
        if !base.join(bundle).exists() {
            continue;
        }
        let mut doc = read_json(&base.join(bundle))?;
        for (id, text) in entries {
            doc.set(id, J::Str(text.clone()));
        }
        if let Some(list) = additions.get_mut(bundle) {
            apply_additions(&mut doc, list).map_err(|e| format!("{bundle}: {e}"))?;
        }
        overlay.write(bundle, &serde_json::to_vec(&doc)?)?;
        if *bundle == PLACED_FEATURES {
            placed_doc = Some(doc);
        } else if *bundle == BIOMES {
            biome_doc = Some(doc);
        }
    }
    if !modifiers.is_empty() || (!mods.is_empty() && base.join(BIOMES).exists()) {
        place_in_biomes(
            base,
            &overlay,
            &modifiers,
            modifier_sources,
            inventory.server_ids().map(str::to_owned).collect(),
            biome_tag_doc,
            placed_doc,
            biome_doc,
            &tags,
            &mut warnings,
        )?;
    }
    if !structure_modifiers.is_empty() {
        structures::apply(base, &overlay, &structure_modifiers, &tags, &mut warnings)?;
    }
    // The commands suggest ids from `command-registries.json`: add the
    // structures, pools, sets and features the mods bring.
    let registries = out_path(&overlay, "command-registries.json");
    if let Ok(mut doc) = read_json(&registries) {
        // Registry names hold `/`, so each key is looked up by itself.
        let mut add = |keys: &[&str], new: &[J]| {
            let found = keys.iter().try_fold(&mut doc, |j, k| j.get_mut(k));
            if let Some(J::Arr(ids)) = found {
                for id in new {
                    if !ids.contains(id) {
                        ids.push(id.clone());
                    }
                }
            }
        };
        for (bundle, registry) in COMMAND_REGISTRIES {
            let new: Vec<J> = worldgen
                .get(bundle)
                .into_iter()
                .flatten()
                .map(|(id, _)| J::Str(id.clone()))
                .collect();
            add(&["by_registry", registry, "ids"], &new);
        }
        overlay.write("command-registries.json", &serde_json::to_vec(&doc)?)?;
    }
    // A block without its own blockstate looks like its template, so every
    // state still has a model.
    for m in mods {
        for block in &m.content.blocks {
            let (ns, path) = block.id.split_once(':').unwrap_or((&m.id, &block.id));
            let own = format!("assets/{ns}/blockstates/{path}.json");
            if m.content.files.contains(&own) {
                continue;
            }
            let template = block.template.trim_start_matches("minecraft:");
            let vanilla = base.join(format!("assets/minecraft/blockstates/{template}.json"));
            overlay.write(&own, &fs::read(&vanilla)?)?;
        }
    }
    // Vanilla's namespace isn't a content mod's, even when a mod ships files
    // under it (`data/minecraft/tags/...`): every loader reads it already, and
    // listed again it read each vanilla recipe twice, once as `minecraft:<name>`.
    namespaces.remove("minecraft");
    overlay.write(MARKER, &serde_json::to_vec(&namespaces)?)?;
    let requirements =
        collect_jar_requirements(mods.iter().map(|m| (m.id.as_str(), m.jars.as_slice())))?;
    overlay.write(JAR_INPUTS, &serde_json::to_vec(&requirements)?)?;
    overlay.write(
        sunrise_mod_package::enabled::MARKER,
        &serde_json::to_vec(inventory)?,
    )?;
    let by_item = |value: fn(&NewItem) -> Option<&str>| {
        let items = plan.items.iter();
        items
            .filter_map(|i| Some((i.rename.to.as_str(), value(i)?)))
            .collect::<BTreeMap<_, _>>()
    };
    use sunrise_items::items::{MOD_CRAFT_REMAINDERS, MOD_ITEM_BLOCKS, MOD_ITEM_TEMPLATES};
    for (name, map) in [
        (
            MOD_CRAFT_REMAINDERS,
            by_item(|i| i.crafting_remainder.as_deref()),
        ),
        (MOD_ITEM_TEMPLATES, by_item(|i| i.template.as_deref())),
        (MOD_ITEM_BLOCKS, by_item(|i| i.block.as_deref())),
    ] {
        if !map.is_empty() {
            overlay.write(name, &serde_json::to_vec(&map)?)?;
        }
    }
    let arm_poses: BTreeMap<&str, sunrise_mod_package::content::ArmPose> = plan // LOOKUP
        .items
        .iter()
        .filter_map(|i| Some((i.rename.to.as_str(), i.arm_pose?)))
        .collect();
    if !arm_poses.is_empty() {
        overlay.write(
            sunrise_items::items::MOD_ITEM_ARM_POSES,
            &serde_json::to_vec(&arm_poses)?,
        )?;
    }
    overlay.write(
        BLOCK_ENTITY_TYPES,
        &serde_json::to_vec(&plan.block_entity_factories)?,
    )?;
    // clients must agree on the block states and the items', mob effects',
    // entity types', block entity types' and menu types' network ids.
    if !plan.blocks.is_empty()
        || !plan.items.is_empty()
        || !plan.effects.is_empty()
        || !plan.fluids.is_empty()
        || !plan.entity_types.is_empty()
        || !plan.block_entity_types.is_empty()
        || !plan.menu_types.is_empty()
    {
        overlay.write(crate::content_identity::MARKER, b"1")?;
    }
    overlay.write(WARNINGS, warnings.join("\n").as_bytes())?;
    let generated = serde_json::to_vec(
        &*overlay
            .written
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )?;
    overlay.write(GENERATED_FILES, &generated)?;
    let _ = fs::remove_dir_all(out);
    fs::rename(&tables_root, out)?;
    Ok(warnings)
}

/// Takes the roots folder's lock, waiting (and saying so) while another process holds it. A
/// filesystem that can't lock goes on without one, as starts did before the lock.
fn lock_roots(roots: &Path) -> Result<Option<fs::File>> {
    fs::create_dir_all(roots)?;
    let path = roots.join(ROOTS_LOCK);
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let locked = match file.try_lock() {
        Ok(()) => Ok(()),
        Err(fs::TryLockError::WouldBlock) => {
            log::info!("Sunrise: waiting for another Sunrise process preparing mod content");
            file.lock()
        }
        Err(fs::TryLockError::Error(e)) => Err(e),
    };
    // Whatever a filesystem answers to a lock (none at all, or NFS without lockd), a start that
    // worked without the lock still starts.
    match locked {
        Ok(()) => Ok(Some(file)),
        Err(e) => {
            log::warn!(
                "Sunrise: {} can't be locked ({e}): preparing mod content without it",
                path.display()
            );
            Ok(None)
        }
    }
}

/// A registry whose mod entries root-only readers need beside the merged vanilla tags.
#[derive(Clone, Copy)]
enum RootRegistry {
    DamageType,
    Enchantment,
}

impl RootRegistry {
    /// The registry `data/<ns>/<kind>/<path>.json` is an entry of.
    fn of(file: &str) -> Option<Self> {
        let (_, rest) = file.strip_prefix("data/")?.split_once('/')?;
        let (kind, path) = rest.split_once('/')?;
        let registry = match kind {
            "damage_type" => Self::DamageType,
            "enchantment" => Self::Enchantment,
            _ => return None,
        };
        path.ends_with(".json").then_some(registry)
    }

    /// Enchantment copies stay out of the root's `data/`, which world loads read beside the pack stack.
    fn target(self, file: &str) -> String {
        match self {
            Self::DamageType => file.to_owned(),
            Self::Enchantment => format!("{}/{file}", crate::enchant::ROOT_ONLY_REGISTRIES),
        }
    }
}

/// The bytes without `neoforge:conditions`, decoded as `ConditionalOps` does but on the raw text, which keeps each number's decimal.
fn without_conditions(bytes: &[u8], owner: &str, file: &str) -> Result<Vec<u8>> {
    use serde_json::value::RawValue;
    let mut fields: BTreeMap<String, Box<RawValue>> = // LOOKUP
        serde_json::from_slice(bytes).map_err(|e| format!("mod {owner}: {file}: {e}"))?;
    if fields.remove("neoforge:conditions").is_none() {
        return Ok(bytes.to_vec());
    }
    Ok(match fields.remove("neoforge:value") {
        Some(payload) => payload.get().as_bytes().to_vec(),
        None => serde_json::to_vec(&fields)?,
    })
}

/// Builds a root using the owning load's condition registrations.
pub fn resource_root_with_conditions(
    base: &Path,
    jar_store: &Path,
    mods: &[ContentMod],
    cache: &Path,
    inventory: &sunrise_mod_package::enabled::EnabledMods,
    conditions: &sunrise_world::conditions::LoadConditions,
) -> Result<PathBuf> {
    check_namespace_clashes(mods)?;
    let has_content = mods.iter().any(contributes_tables_or_data);
    if inventory.is_empty() && !has_content {
        return Ok(base.to_owned());
    }
    // Resolved once: the stamp and the build must name the same directory.
    let base = &real_base(base)?;
    let mut stamp = if has_content {
        stamp(base, jar_store, mods, inventory)?
    } else {
        code_only_stamp(base, inventory)?
    };
    if has_content && conditions.has_registered() {
        use std::hash::{Hash, Hasher};
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        stamp.hash(&mut hash);
        conditions.hash(&mut hash);
        // Handlers can read config that has no persistent fingerprint. Give each
        // build a fresh root, leaving every previously usable root untouched.
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
            .hash(&mut hash);
        stamp = format!("{:016x}{stamp}", hash.finish());
    }
    let roots = cache.join("mod-content");
    let out = roots.join(&stamp[..ROOT_NAME]);
    // Game folders that reach one stamp share its root: one process at a time checks, builds
    // or prunes in this cache, so none deletes or replaces a root another is reading.
    let _lock = lock_roots(&roots)?;
    if fs::read(out.join(STAMP)).is_ok_and(|s| s == stamp.as_bytes())
        && fs::read(out.join(sunrise_mod_package::enabled::MARKER)).is_ok_and(|bytes| {
            serde_json::from_slice::<sunrise_mod_package::enabled::EnabledMods>(&bytes)
                .is_ok_and(|loaded| &loaded == inventory)
        })
    {
        // A reused root warns as the build did.
        let warnings = fs::read_to_string(out.join(WARNINGS)).unwrap_or_default();
        warnings.lines().for_each(|w| log::warn!("Sunrise: {w}"));
        // Used again: kept another day. Marked beside the root, not in it: the pack overlay
        // laid over the root reads its files, and a rewritten one would rebuild it (#12403).
        let _ = fs::write(used_path(&out), b"");
        return Ok(out);
    }
    if has_content {
        for warning in build_with_conditions(base, jar_store, mods, &out, inventory, conditions)? {
            log::warn!("Sunrise: {warning}");
        }
    } else {
        // Code-only packages still own an inventory generation, but need no
        // registry-table rewrite or content scan. Existing tables stay linked.
        let overlay = Overlay::new(base, &out)?;
        overlay.write(
            sunrise_mod_package::enabled::MARKER,
            &serde_json::to_vec(inventory)?,
        )?;
        overlay.write(GENERATED_FILES, b"[]")?;
    }
    fs::write(out.join(STAMP), stamp)?;
    prune_roots(&roots, &out, KEEP_ROOTS);
    Ok(out)
}
