//! The Sunrise side of a mod port's harness (tools/mod_port_harness.py,
//! docs/modpacks.md): builds the content root for carried-over mods and
//! writes what Sunrise makes of every block state, drop, recipe and tag the
//! NeoForge oracle exported.
//!
//! cargo run -p sunrise-client-lib --example mod_port_probe -- PREPARED WORK OUT.json [MOD...]
//!
//! WORK is a `sunrise-port-pack` work folder: `oracle/facts.json` and
//! `mods/<id>/carry/`. The root is built in `WORK/sunrise-root`.
extern crate sunrise_client_lib as sunrise_client;
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::Path,
};
use sunrise_client::{
    Result,
    assets::Assets,
    blocks::BlockFacts,
    crafting::{Recipe, Recipes},
    enchant::Enchantments,
    items::{ItemStack, Items},
    mod_content::{self, ContentMod},
    stations::StationRecipes,
};
use sunrise_core::{
    geometry::{Axis, Vec3},
    identifier::Identifier,
    random::{LegacyRandom, RandomSource},
};
use sunrise_game_data::tags::{RegistrySource, TagGeneration, TagSources};
use sunrise_items::loot_caps::{ItemCaps, ItemRegistries};
use sunrise_world::chunk::BlockState;
use sunrise_world::loot::access::{
    BlockFacts as LootBlockFacts, BlockPropertyKind, ClockLayout, ClockValues, LootBlockDefinition,
    LootFacts, LootOps, LootParam, LootStreams, ParamSet,
};
use sunrise_world::loot::eval;
use sunrise_world::loot::{LootAbilityTool, LootToolAccess, PackOverlay};
use sunrise_world::proof::k_p1::{ProofEffects, ProofReads};
use sunrise_world::registry::{BlockRegistry, BlockStateId};
use sunrise_world::rows::{BlockRow, RegistryRows, RowRegistry};

fn boxes(list: impl IntoIterator<Item = [f64; 6]>) -> Value {
    let mut v: Vec<[f64; 6]> = list.into_iter().collect();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    json!(v)
}

fn sound(s: &mod_api::BlockSoundType) -> Value {
    json!({"volume": s.volume, "pitch": s.pitch, "break": s.break_sound.as_str(),
        "step": s.step.as_str(), "place": s.place.as_str(), "hit": s.hit.as_str(),
        "fall": s.fall.as_str()})
}

fn tool(name: &str) -> Option<ItemStack> {
    match name {
        "hand" => None,
        "silk_touch_pickaxe" => {
            let mut pick = ItemStack::new("minecraft:diamond_pickaxe", 1);
            pick.enchant("minecraft:silk_touch", 1);
            Some(pick)
        }
        other => Some(ItemStack::new(&format!("minecraft:{other}"), 1)),
    }
}

fn identifiers<'s>(ids: impl IntoIterator<Item = &'s str>) -> Result<Vec<Identifier>> {
    Ok(ids
        .into_iter()
        .map(Identifier::parse)
        .collect::<std::result::Result<_, _>>()?)
}

fn tag_members(order: &HashMap<String, Vec<String>>) -> Result<Vec<(Identifier, Vec<Identifier>)>> {
    order
        .iter()
        .map(|(tag, members)| {
            Ok((
                Identifier::parse(tag)?,
                identifiers(members.iter().map(String::as_str))?,
            ))
        })
        .collect()
}

enum PropertyType<'r> {
    Boolean,
    Integer { min: i32, max: i32 },
    Enum(Vec<&'r str>),
}

/// A block's `StateDefinition` as a loot predicate reads its property types.
struct StateDefinition<'r> {
    id: Identifier,
    types: Vec<(&'r str, PropertyType<'r>)>,
}

impl<'r> StateDefinition<'r> {
    fn of(registry: &'r BlockRegistry, state: &'r BlockState) -> Option<Self> {
        let types = state
            .properties
            .keys()
            .map(|name| {
                let values = registry.property_values(&state.name, name);
                let numbers: Option<Vec<i32>> = values.iter().map(|v| v.parse().ok()).collect();
                let kind = if values.iter().all(|v| matches!(*v, "true" | "false")) {
                    PropertyType::Boolean
                } else if let Some((min, max)) =
                    numbers.and_then(|n| Some((n.iter().copied().min()?, n.iter().copied().max()?)))
                {
                    PropertyType::Integer { min, max }
                } else {
                    PropertyType::Enum(values)
                };
                (name.as_str(), kind)
            })
            .collect();
        Some(Self {
            id: Identifier::parse(&state.name).ok()?,
            types,
        })
    }
}

impl LootBlockDefinition for StateDefinition<'_> {
    fn id(&self) -> &Identifier {
        &self.id
    }

    fn property(&self, name: &str) -> Option<BlockPropertyKind<'_>> {
        let (_, kind) = self.types.iter().find(|(property, _)| *property == name)?;
        Some(match kind {
            PropertyType::Boolean => BlockPropertyKind::Boolean,
            PropertyType::Integer { min, max } => BlockPropertyKind::Integer {
                min: *min,
                max: *max,
            },
            PropertyType::Enum(values) => BlockPropertyKind::Enum { values },
        })
    }
}

/// The catalog's block loot tables, rolled over the item and block rows and tags they were bound against.
struct BlockRolls<'a> {
    items: &'a Items,
    tags: TagGeneration,
    reads: ProofReads,
}

impl<'a> BlockRolls<'a> {
    fn new(items: &'a Items) -> Result<Self> {
        let mut blocks: Vec<&str> = items.block_items.keys().map(String::as_str).collect();
        blocks.sort_unstable();
        let item_ids: Vec<&str> = items.registry_order.iter().map(|id| &**id).collect();
        let sources = TagSources {
            item: RegistrySource {
                ids: identifiers(item_ids.iter().copied())?,
                tags: tag_members(&items.item_tag_order)?,
            },
            block: RegistrySource {
                ids: identifiers(blocks.iter().copied())?,
                tags: tag_members(&items.block_tag_order)?,
            },
            ..Default::default()
        };
        let rows = blocks
            .iter()
            .zip(0..)
            .map(|(id, row)| (RowRegistry::BLOCK, *id, row))
            .chain(
                item_ids
                    .iter()
                    .zip(0..)
                    .map(|(id, row)| (RowRegistry::ITEM, *id, row)),
            );
        let layout = ClockLayout::builtin();
        let totals: std::sync::Arc<[i64]> = layout.ids().map(|_| 0).collect();
        Ok(Self {
            items,
            tags: TagGeneration::bind_with_rows(rows, &sources),
            reads: ProofReads::new(
                ClockValues::new(layout, totals).map_err(|error| format!("{error:?}"))?,
            ),
        })
    }

    /// One non-empty-stack roll of `state`'s table broken with `held` (none is the empty stack).
    fn roll(
        &self,
        registry: &BlockRegistry,
        state: BlockStateId,
        held: Option<&ItemStack>,
        random: &mut impl RandomSource,
    ) -> Result<Vec<ItemStack>> {
        let (Some(row), Some(name)) = (
            registry.state(state),
            self.items.block_loot_table(registry, state),
        ) else {
            return Ok(Vec::new());
        };
        let generation = self.items.loot_generation();
        let Some(table) = Identifier::parse(&name)
            .ok()
            .and_then(|id| generation.table_id(&id))
        else {
            return Ok(Vec::new());
        };
        let Some(definition) = StateDefinition::of(registry, row) else {
            return Ok(Vec::new());
        };
        let properties: Vec<(&str, &str)> = row
            .properties
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        let block = LootBlockFacts {
            block: BlockRow(
                self.tags
                    .row(RowRegistry::BLOCK, &definition.id)
                    .unwrap_or(u32::MAX),
            ),
            properties: &properties,
            definition: &definition,
            entity: None,
        };
        let empty = ItemStack::new("minecraft:air", 0);
        let facts = LootFacts {
            set: ParamSet::default()
                .with(LootParam::Origin)
                .with(LootParam::BlockState)
                .with(LootParam::Tool),
            origin: Some(Vec3::new(0.5, 0.5, 0.5)),
            this: None,
            interacting: None,
            target: None,
            attacker: None,
            direct_attacker: None,
            last_damage_player: None,
            damage: None,
            tool: Some(held.unwrap_or(&empty) as &dyn LootToolAccess),
            tool_extra: Some(held.unwrap_or(&empty) as &dyn LootAbilityTool),
            explosion_radius: None,
            block: Some(block),
            enchantment_level: None,
            enchantment_active: None,
            container: None,
            luck: 0.0,
        };
        let registries = ItemRegistries::bind(&self.tags);
        let caps = ItemCaps::new(self.items, &registries);
        let mut effects = ProofEffects::default();
        let rolled = eval::roll_root(
            generation,
            table,
            LootStreams::Given(random),
            LootOps {
                facts: &facts,
                reads: &self.reads,
                items: &caps,
                dynamic: None,
                effects: &mut effects,
            },
        )
        .map_err(|error| format!("loot table {name}: {error}"))?;
        Ok(rolled
            .stacks
            .into_iter()
            .filter(|s| s.count > 0 && &*s.item != "minecraft:air")
            .collect())
    }
}

/// An equipment asset's first humanoid layers as files under the root, as worn armour reads them.
fn equipment_textures(root: &Path, asset: &str) -> Value {
    let (ns, path) = asset.split_once(':').unwrap_or(("minecraft", asset));
    let Ok(doc) = fs::read(root.join(format!("assets/{ns}/equipment/{path}.json"))) else {
        return Value::Null;
    };
    let doc: Value = serde_json::from_slice(&doc).unwrap_or_default();
    let mut out = Map::new();
    for kind in ["humanoid", "humanoid_leggings"] {
        if let Some(texture) = doc["layers"][kind][0]["texture"].as_str() {
            let (tns, tpath) = texture.split_once(':').unwrap_or(("minecraft", texture));
            let file = root.join(format!(
                "assets/{tns}/textures/entity/equipment/{kind}/{tpath}.png"
            ));
            out.insert(kind.into(), json!(file.exists().then_some(file)));
        }
    }
    Value::Object(out)
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [base, work, out, wanted @ ..] = args.as_slice() else {
        return Err("usage: mod_port_probe PREPARED WORK OUT.json [MOD...]".into());
    };
    let (base, work) = (Path::new(base), Path::new(work));
    let oracle: Value = serde_json::from_slice(&fs::read(work.join("oracle/facts.json"))?)?;
    let mut mods = Vec::new();
    let mut inventory = Vec::new();
    for entry in fs::read_dir(work.join("mods"))?.flatten() {
        let id = entry.file_name().to_string_lossy().into_owned();
        let dir = entry.path().join("carry");
        if !(wanted.is_empty() || wanted.contains(&id)) || !dir.is_dir() {
            continue;
        }
        let package = sunrise_mod_package::Package::read(&dir)?;
        let content = sunrise_mod_package::Content::read(&dir, &package.manifest)?;
        inventory.push((package.manifest.id.clone(), package.manifest.side));
        mods.push(ContentMod {
            id: package.manifest.id.clone(),
            content,
            jars: package.manifest.jar,
        });
    }
    mods.sort_by(|a, b| a.id.cmp(&b.id));
    let root = work.join("sunrise-root");
    let began = std::time::Instant::now();
    let step = |what: &str| {
        let what = what.to_owned();
        move |e: Box<dyn std::error::Error>| format!("{what}: {e}")
    };
    mod_content::build(
        base,
        &sunrise_client::logging::game_home().join("jars"),
        &mods,
        &root,
        &sunrise_mod_package::enabled::EnabledMods::new(inventory),
    )
    .map_err(step("content root"))?;
    let built = began.elapsed().as_secs_f64();
    let assets = Assets::load(&root).map_err(step("assets"))?;
    let registry = assets.registry;
    let facts = BlockFacts::load(&root, registry).map_err(step("block facts"))?;
    let defaults =
        sunrise_world::item_defaults::read(&root).map_err(|error| format!("items: {error}"))?;
    let items = Items::load(&root, registry, &facts, &PackOverlay::NONE, &defaults)
        .map_err(step("items"))?;
    let rolls = BlockRolls::new(&items)?;
    let recipes = Recipes::load(&root, &items, &PackOverlay::NONE, &server_load())
        .map_err(step("recipes"))?;
    let stations = StationRecipes::load(&root, &items, &PackOverlay::NONE, &server_load())?;
    let enchantments = Enchantments::load(&root, &defaults)?;
    let collisions =
        sunrise_client::collisions::load(&root, registry).map_err(step("collisions"))?;
    let loaded = began.elapsed().as_secs_f64() - built;
    let ours = |id: &str| {
        id.split_once(':').is_some_and(|(ns, _)| {
            mods.iter()
                .any(|m| m.content.namespaces.iter().any(|n| n == ns))
        })
    };
    let tools: Vec<String> = serde_json::from_value(oracle["tools"].clone())?;

    let mut blocks = Map::new();
    for (name, block) in oracle["blocks"].as_object().ok_or("oracle: no blocks")? {
        if !ours(name) {
            continue;
        }
        let Some(default) = registry.default_state(name) else {
            blocks.insert(name.clone(), Value::Null);
            continue;
        };
        let mut states = Map::new();
        for (key, o) in block["states"].as_object().into_iter().flatten() {
            let properties: BTreeMap<String, String> = key
                .split(',')
                .filter(|p| !p.is_empty())
                .filter_map(|p| p.split_once('='))
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect();
            let descriptor = BlockState {
                name: name.clone(),
                properties: properties.into(),
            };
            let Some(id) = registry.id(&descriptor) else {
                states.insert(key.clone(), Value::Null);
                continue;
            };
            let f = facts.get(id);
            let collision = collisions
                .cached_shapes()
                .cached_shape(id)
                .ok()
                .flatten()
                .map(|s| {
                    boxes(s.boxes().iter().map(|b| {
                        [
                            b.min(Axis::X),
                            b.min(Axis::Y),
                            b.min(Axis::Z),
                            b.max(Axis::X),
                            b.max(Axis::Y),
                            b.max(Axis::Z),
                        ]
                    }))
                });
            let mut row = json!({
                "hardness": f.hardness,
                "explosion_resistance": f.explosion_resistance,
                "emission": f.emission,
                "requires_tool": f.requires_tool,
                "friction": f.friction,
                "map_color_id": f.map_color,
                "can_occlude": f.can_occlude,
                "sound": sound(&f.sounds),
                "outline": boxes(f.outline.iter().copied()),
                "collision": collision,
                "classes": f.classes.iter().map(|c| &**c).collect::<Vec<_>>(),
            });
            if o.get("drops").is_some() {
                let mut drops = Map::new();
                for t in &tools {
                    let mut random = LegacyRandom::new(0);
                    let held = tool(t);
                    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
                    for s in rolls.roll(registry, id, held.as_ref(), &mut random)? {
                        *counts.entry(s.item.to_string()).or_default() += s.count;
                    }
                    drops.insert(t.clone(), json!(counts));
                }
                row["drops"] = Value::Object(drops);
            }
            states.insert(key.clone(), row);
        }
        let item = facts.get(default).item.to_string();
        blocks.insert(
            name.clone(),
            json!({"states": states, "item": item, "item_known": items.items.contains_key(&*item)}),
        );
    }

    // Vanilla's sounds, by block: the harness maps the oracle's version's
    // sound events to this one's through them.
    let mut vanilla_sounds = Map::new();
    for name in oracle["blocks"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, _)| k)
    {
        if let Some(id) = name
            .starts_with("minecraft:")
            .then(|| registry.default_state(name))
            .flatten()
        {
            vanilla_sounds.insert(name.clone(), sound(&facts.get(id).sounds));
        }
    }

    let mut item_rows = Map::new();
    for name in oracle["items"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, _)| k)
    {
        item_rows.insert(
            name.clone(),
            match items.items.get(name.as_str()) {
                Some(i) => {
                    let props = enchantments.props(name);
                    let repairable: Vec<String> = props
                        .into_iter()
                        .flat_map(|p| &p.repairable)
                        .flat_map(|r| match r.strip_prefix('#') {
                            Some(tag) => items.item_tag_order.get(tag).cloned().unwrap_or_default(),
                            None => vec![r.clone()],
                        })
                        .collect();
                    json!({
                        "max_stack_size": i.max_stack,
                        "block": i.block.map(|b| b.0),
                        "max_damage": i.max_damage,
                        "modifiers": i.modifiers.iter().map(|m| {
                            json!({"type": m.attribute, "id": m.id, "amount": m.amount, "operation": m.operation, "slot": m.slot})
                        }).collect::<Vec<_>>(),
                        "tool": i.tool_damage_per_block.map(|per_block| json!({
                            "rules": i.tool.iter().map(|r| json!({"blocks": r.blocks, "speed": r.speed, "correct_for_drops": r.correct})).collect::<Vec<_>>(),
                            "default_mining_speed": i.tool_default_speed,
                            "damage_per_block": per_block,
                        })),
                        "enchantable": props.map_or(0, |p| p.enchantable),
                        "repairable": repairable,
                        "equip_slot": i.equip_slot,
                        "equip_asset": i.equip_asset,
                        "equipment": i.equip_asset.as_deref().map(|a| equipment_textures(&root, a)),
                        "food": i.food.map(|(nutrition, saturation)| json!({"nutrition": nutrition, "saturation": saturation})),
                    })
                }
                None => Value::Null,
            },
        );
    }

    let sorted = |list: &[String]| {
        let mut v = list.to_vec();
        v.sort();
        v.dedup();
        v
    };
    let mut recipe_rows = Map::new();
    for (name, recipe) in &recipes.crafting {
        if !ours(name) {
            continue;
        }
        let row = match recipe {
            Recipe::Shaped { cells, result, .. } => json!({
                "result": result.item.as_deref(), "count": result.count,
                "ingredients": cells.iter().flatten().map(|i| sorted(&i.order)).collect::<Vec<_>>()}),
            Recipe::Shapeless {
                ingredients,
                result,
            } => json!({
                "result": result.item.as_deref(), "count": result.count,
                "ingredients": ingredients.iter().map(|i| sorted(&i.order)).collect::<Vec<_>>()}),
            Recipe::Special(_) | Recipe::Mod(_) => json!({"special": true}),
        };
        recipe_rows.insert(name.clone(), row);
    }
    for c in recipes.cooking.iter().filter(|c| ours(&c.id)) {
        recipe_rows.insert(
            c.id.clone(),
            json!({"result": &*c.result.item, "count": c.result.count,
                "ingredients": [sorted(&c.ingredient.order)]}),
        );
    }
    for s in stations.stonecutting.iter().filter(|s| ours(&s.id)) {
        recipe_rows.insert(
            s.id.clone(),
            json!({"result": &*s.result.item, "count": s.result.count,
                "ingredients": [sorted(&s.input.order)]}),
        );
    }

    let mut block_tags = Map::new();
    for (tag, members) in &items.block_tags {
        let mut ids: Vec<&String> = members.iter().filter(|m| ours(m)).collect();
        if !ids.is_empty() {
            ids.sort();
            block_tags.insert(tag.clone(), json!(ids));
        }
    }

    let report = json!({
        "states": registry.len(),
        "build_seconds": built,
        "load_seconds": loaded,
        "blocks": blocks,
        "items": item_rows,
        "recipes": recipe_rows,
        "block_tags": block_tags,
        "vanilla_sounds": vanilla_sounds,
    });
    fs::write(out, serde_json::to_vec(&report)?)?;
    println!(
        "{out}: {} blocks, {} items, {} recipes; root built in {built:.2} s, loaded in {loaded:.2} s",
        blocks.len(),
        item_rows.len(),
        recipe_rows.len()
    );
    Ok(())
}

fn server_load() -> sunrise_world::native_load_context::LoadContext {
    use sunrise_world::native_load_context::{DataLoadOrigin, LoadContext, LoadInputs};
    LoadContext::new(
        DataLoadOrigin::ServerDataLoad,
        std::sync::Arc::new(LoadInputs::new(Default::default(), Default::default())),
        [],
    )
}
