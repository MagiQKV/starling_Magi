//! Proof witnesses for vanilla 26.3 loot registries and schema coverage.
use crate::loot::kinds::{
    BonusFormulaKind, FloatProviderKind, IntProviderKind, LevelBasedValueKind, LootConditionKind,
    LootEntryKind, LootFunctionKind, SlotSourceKind, ValueEffectKind,
};
use crate::loot::schema::{
    ENTRY_COMMON, FUNCTION_COMMON, FieldSchema, KindSchema, POOL_SCHEMA, Schema, TABLE_SCHEMA,
    VALUE_EFFECT_COMPONENTS, schema,
};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

fn assert_unique_round_trip<K: Copy + Eq + std::fmt::Debug>(
    family: &str,
    items: &[K],
    id_of: fn(K) -> &'static str,
    from_id: fn(&str) -> Option<K>,
) {
    let mut seen = HashSet::with_capacity(items.len());
    for &kind in items {
        let id = id_of(kind);
        assert!(
            id.starts_with("minecraft:") && id.len() > "minecraft:".len(),
            "{family}: invalid id {id:?} for {kind:?}"
        );
        assert!(seen.insert(id), "{family}: duplicate id {id:?}");
        assert_eq!(
            from_id(id),
            Some(kind),
            "{family}: round-trip failed for {id:?}"
        );
    }
}

fn extract_registered_ids(path: &Path) -> HashSet<String> {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    let marker = "Registry.register(registry, \"";
    let mut out = HashSet::new();
    for chunk in text.split(marker).skip(1) {
        let Some((name, rest)) = chunk.split_once('"') else {
            continue;
        };
        let Some(after_comma) = rest.strip_prefix(", ") else {
            continue;
        };
        let line = after_comma.split(['\n', ';']).next().unwrap_or("");
        if !name.is_empty()
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && (line.contains(".CODEC)") || line.contains(".MAP_CODEC)"))
        {
            out.insert(format!("minecraft:{name}"));
        }
    }
    out
}

fn assert_vanilla_bootstrap_matches(
    sources_root: &Path,
    rel_path: &str,
    family: &str,
    sunrise_ids: impl IntoIterator<Item = &'static str>,
) {
    let vanilla = extract_registered_ids(&sources_root.join(rel_path));
    let sunrise: HashSet<String> = sunrise_ids.into_iter().map(str::to_owned).collect();
    assert_eq!(
        sunrise, vanilla,
        "{family}: Sunrise registry ids diverge from vanilla 26.3 bootstrap {rel_path}"
    );
}

#[test]
fn vanilla_26_3_registries_match() {
    assert_eq!(LootFunctionKind::ALL.len(), 42);
    assert_eq!(LootConditionKind::ALL.len(), 20);
    assert_eq!(LootEntryKind::ALL.len(), 9);
    assert_eq!(FloatProviderKind::ALL.len(), 28);
    assert_eq!(IntProviderKind::ALL.len(), 23);
    assert_eq!(SlotSourceKind::ALL.len(), 6);
    assert_eq!(LevelBasedValueKind::ALL.len(), 7);
    assert_eq!(LevelBasedValueKind::REGISTERED.len(), 6);
    assert_eq!(ValueEffectKind::ALL.len(), 6);
    assert_eq!(BonusFormulaKind::ALL.len(), 3);

    assert_unique_round_trip(
        "LootFunctionKind",
        &LootFunctionKind::ALL,
        LootFunctionKind::id,
        LootFunctionKind::from_id,
    );
    assert_unique_round_trip(
        "LootConditionKind",
        &LootConditionKind::ALL,
        LootConditionKind::id,
        LootConditionKind::from_id,
    );
    assert_unique_round_trip(
        "LootEntryKind",
        &LootEntryKind::ALL,
        LootEntryKind::id,
        LootEntryKind::from_id,
    );
    assert_unique_round_trip(
        "FloatProviderKind",
        &FloatProviderKind::ALL,
        FloatProviderKind::id,
        FloatProviderKind::from_id,
    );
    assert_unique_round_trip(
        "IntProviderKind",
        &IntProviderKind::ALL,
        IntProviderKind::id,
        IntProviderKind::from_id,
    );
    assert_unique_round_trip(
        "SlotSourceKind",
        &SlotSourceKind::ALL,
        SlotSourceKind::id,
        SlotSourceKind::from_id,
    );
    assert_unique_round_trip(
        "LevelBasedValueKind::REGISTERED",
        &LevelBasedValueKind::REGISTERED,
        LevelBasedValueKind::id,
        LevelBasedValueKind::from_id,
    );
    assert_eq!(LevelBasedValueKind::Constant.id(), "minecraft:constant");
    assert_eq!(LevelBasedValueKind::from_id("minecraft:constant"), None);
    let level_all_ids: HashSet<&str> = LevelBasedValueKind::ALL.iter().map(|k| k.id()).collect();
    assert_eq!(level_all_ids.len(), LevelBasedValueKind::ALL.len());
    assert_unique_round_trip(
        "ValueEffectKind",
        &ValueEffectKind::ALL,
        ValueEffectKind::id,
        ValueEffectKind::from_id,
    );
    assert_unique_round_trip(
        "BonusFormulaKind",
        &BonusFormulaKind::ALL,
        BonusFormulaKind::id,
        BonusFormulaKind::from_id,
    );

    let Some(workspace_root) = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .map(Path::to_path_buf)
    else {
        return;
    };
    let sources_root = workspace_root.join(".local/minecraft/26.3/sources/client/net/minecraft");
    if !sources_root.is_dir() {
        return;
    }

    assert_vanilla_bootstrap_matches(
        &sources_root,
        "world/level/storage/loot/functions/LootItemFunctions.java",
        "LootFunctionKind",
        LootFunctionKind::ALL.iter().map(|k| k.id()),
    );
    assert_vanilla_bootstrap_matches(
        &sources_root,
        "world/level/storage/loot/predicates/LootItemConditionTypes.java",
        "LootConditionKind",
        LootConditionKind::ALL.iter().map(|k| k.id()),
    );
    assert_vanilla_bootstrap_matches(
        &sources_root,
        "world/level/storage/loot/entries/LootPoolEntries.java",
        "LootEntryKind",
        LootEntryKind::ALL.iter().map(|k| k.id()),
    );
    assert_vanilla_bootstrap_matches(
        &sources_root,
        "world/level/storage/loot/providers/number/floats/ContextFloatProviderTypes.java",
        "FloatProviderKind",
        FloatProviderKind::ALL.iter().map(|k| k.id()),
    );
    assert_vanilla_bootstrap_matches(
        &sources_root,
        "world/level/storage/loot/providers/number/ints/ContextIntProviderTypes.java",
        "IntProviderKind",
        IntProviderKind::ALL.iter().map(|k| k.id()),
    );
    assert_vanilla_bootstrap_matches(
        &sources_root,
        "world/item/slot/SlotSources.java",
        "SlotSourceKind",
        SlotSourceKind::ALL.iter().map(|k| k.id()),
    );
    assert_vanilla_bootstrap_matches(
        &sources_root,
        "world/item/enchantment/LevelBasedValue.java",
        "LevelBasedValueKind",
        LevelBasedValueKind::REGISTERED.iter().map(|k| k.id()),
    );
    assert_vanilla_bootstrap_matches(
        &sources_root,
        "world/item/enchantment/effects/EnchantmentValueEffect.java",
        "ValueEffectKind",
        ValueEffectKind::ALL.iter().map(|k| k.id()),
    );
}

fn assert_schema_valid(label: &str, s: &Schema) {
    let mut seen = HashSet::with_capacity(s.fields.len());
    for field in s.fields {
        assert!(!field.name.is_empty(), "{label}: empty field name");
        assert!(
            seen.insert(field.name),
            "{label}: duplicate field name {:?}",
            field.name
        );
    }
}

fn assert_family_schemas<K: KindSchema + std::fmt::Debug>(
    family: &str,
    items: &[K],
    id_of: fn(K) -> &'static str,
    common: &[FieldSchema],
) {
    for &kind in items {
        let id = id_of(kind);
        let s = schema(kind);
        assert_schema_valid(id, s);
        assert!(
            s.fields.len() >= common.len(),
            "{family} {id}: schema missing common prefix"
        );
        for (idx, expected) in common.iter().enumerate() {
            assert_eq!(
                s.fields[idx].name, expected.name,
                "{family} {id}: common field {idx} mismatch"
            );
            assert_eq!(
                s.fields[idx].presence, expected.presence,
                "{family} {id}: common field {idx} presence mismatch"
            );
        }
    }
}

#[test]
fn schema_covers_every_kind() {
    assert_family_schemas(
        "LootFunctionKind",
        &LootFunctionKind::ALL,
        LootFunctionKind::id,
        FUNCTION_COMMON,
    );
    assert_family_schemas(
        "LootConditionKind",
        &LootConditionKind::ALL,
        LootConditionKind::id,
        &[],
    );
    assert_family_schemas(
        "LootEntryKind",
        &LootEntryKind::ALL,
        LootEntryKind::id,
        ENTRY_COMMON,
    );
    assert_family_schemas(
        "FloatProviderKind",
        &FloatProviderKind::ALL,
        FloatProviderKind::id,
        &[],
    );
    assert_family_schemas(
        "IntProviderKind",
        &IntProviderKind::ALL,
        IntProviderKind::id,
        &[],
    );
    assert_family_schemas(
        "SlotSourceKind",
        &SlotSourceKind::ALL,
        SlotSourceKind::id,
        &[],
    );
    assert_family_schemas(
        "LevelBasedValueKind",
        &LevelBasedValueKind::ALL,
        LevelBasedValueKind::id,
        &[],
    );
    assert_family_schemas(
        "ValueEffectKind",
        &ValueEffectKind::ALL,
        ValueEffectKind::id,
        &[],
    );

    assert_schema_valid("TABLE_SCHEMA", &TABLE_SCHEMA);
    assert_schema_valid("POOL_SCHEMA", &POOL_SCHEMA);
    assert_eq!(VALUE_EFFECT_COMPONENTS.len(), 19);
    let mut component_ids = HashSet::with_capacity(VALUE_EFFECT_COMPONENTS.len());
    for &(id, _) in &VALUE_EFFECT_COMPONENTS {
        assert!(
            id.starts_with("minecraft:") && id.len() > "minecraft:".len(),
            "invalid value-effect component id {id:?}"
        );
        assert!(
            component_ids.insert(id),
            "duplicate value-effect component id {id:?}"
        );
    }
    for &kind in &BonusFormulaKind::ALL {
        assert_eq!(BonusFormulaKind::from_id(kind.id()), Some(kind));
    }
}
