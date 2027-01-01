use super::{
    BlockStateDefinition, BlockStateFile, Variant, VariantSet,
    bind::{PropertySchema, PropertyValues, SelectedModels},
    choice::{CompiledChoices, PropertyValues as ModelValues},
};
use std::collections::{BTreeMap, BTreeSet};
use sunrise_core::random::LegacyRandom;

/// A file naming a definition type is kept whole for the type, with the type id read as an
/// identifier is; its `variants` are the type's to read, not vanilla's.
#[test]
fn a_definition_type_keeps_the_whole_file_for_its_type() {
    let text =
        r#"{"neoforge:definition_type":"lamps:by_power","on":"lamps:block/on","variants":7}"#;
    let BlockStateFile::Typed { kind, config } = BlockStateFile::from_json(text).unwrap() else {
        panic!("a typed file");
    };
    assert_eq!(kind, "lamps:by_power");
    assert_eq!(config["on"], "lamps:block/on");
    assert_eq!(config["variants"], 7);
}

/// The type id must be a string that reads as an identifier, or the file doesn't read.
#[test]
fn a_definition_type_that_isnt_an_identifier_is_refused() {
    for kind in ["3", r#""Lamps:By Power""#, "null", "{}"] {
        let text = format!(r#"{{"neoforge:definition_type":{kind}}}"#);
        assert!(BlockStateFile::from_json(&text).is_err(), "{kind}");
    }
}

/// Without the key, variants and multipart read exactly as vanilla's definitions do.
#[test]
fn a_file_without_a_type_reads_as_vanilla() {
    for text in [
        r#"{"variants":{"lit=true":{"model":"block/a","y":90},"lit=false":[{"model":"b"},{"model":"c","weight":3}]}}"#,
        r#"{"multipart":[{"apply":{"model":"block/post"}},{"when":{"OR":[{"north":"true"},{"east":"low|tall"}]},"apply":{"model":"block/side","uvlock":true}}]}"#,
    ] {
        assert_eq!(
            BlockStateFile::from_json(text).unwrap(),
            BlockStateFile::Vanilla(BlockStateDefinition::from_json(text).unwrap())
        );
    }
    let variants = r#"{"variants":{"":{"model":"block/a","x":270}}}"#;
    let BlockStateFile::Vanilla(definition) = BlockStateFile::from_json(variants).unwrap() else {
        panic!("vanilla");
    };
    assert_eq!(
        definition.variants.unwrap(),
        [(
            String::new(),
            VariantSet::Single(Variant {
                model: "minecraft:block/a".into(),
                rotations: [3, 0, 0],
                uv_lock: false,
            })
        )]
    );
    assert!(BlockStateFile::from_json(r#"{"variants":{}}"#).is_err());
    assert!(BlockStateFile::from_json(r#"{}"#).is_err());
}

/// Picks become one variant per distinct pick, bound by state; a state with no pick is unbound.
#[test]
fn picks_bind_each_state_to_its_variant_and_share_equal_ones() {
    let on = Variant::new("lamps:block/on", [0, 5, 0], false).unwrap();
    let off = Variant::new("block/off", [0; 3], true).unwrap();
    assert_eq!(on.rotations, [0, 1, 0], "five quarter turns are one");
    assert_eq!(off.model, "minecraft:block/off");
    let (definition, bound) = BlockStateDefinition::from_picks(vec![
        Some(off.clone()),
        None,
        Some(on.clone()),
        Some(off.clone()),
    ]);
    assert_eq!(
        bound,
        [
            Some(SelectedModels::Variant(0)),
            None,
            Some(SelectedModels::Variant(1)),
            Some(SelectedModels::Variant(0)),
        ]
    );
    let variants: Vec<_> = definition
        .variants
        .unwrap()
        .into_iter()
        .map(|(_, set)| set)
        .collect();
    assert_eq!(variants, [VariantSet::Single(off), VariantSet::Single(on)]);
    assert!(definition.multipart.is_none());
    assert!(Variant::new("Bad Model", [0; 3], false).is_err());
}

/// The vanilla binding is untouched: a variant key picks its states and a multipart its parts.
#[test]
fn vanilla_variants_and_multipart_bind_as_before() {
    let schema: PropertySchema = BTreeMap::from([(
        "lit".to_owned(),
        PropertyValues::Named(BTreeSet::from(["false".to_owned(), "true".to_owned()])),
    )]);
    let states: Vec<_> = ["false", "true"]
        .map(|lit| BTreeMap::from([("lit".to_owned(), lit.to_owned())]))
        .into();
    let variants = BlockStateDefinition::from_json(
        r#"{"variants":{"lit=true":{"model":"block/on"},"lit=false":{"model":"block/off"}}}"#,
    )
    .unwrap();
    assert_eq!(
        variants.bind(&schema, &states).unwrap(),
        [
            Some(SelectedModels::Variant(1)),
            Some(SelectedModels::Variant(0))
        ]
    );
    let multipart = BlockStateDefinition::from_json(
        r#"{"multipart":[{"apply":{"model":"block/base"}},{"when":{"lit":"true"},"apply":{"model":"block/flame"}}]}"#,
    )
    .unwrap();
    assert_eq!(
        multipart.bind(&schema, &states).unwrap(),
        [
            Some(SelectedModels::Multipart(vec![0])),
            Some(SelectedModels::Multipart(vec![0, 1]))
        ]
    );
}

const SELECT: &str = r#"{"variants":{"":{"sunrise:select":{"property":"gore:level",
    "cases":[{"when":"off","apply":{"model":"gore:block/sealed"}},
             {"when":["low","mid"],"apply":[{"model":"gore:block/part_a","weight":1},{"model":"gore:block/part_b","weight":2}]}],
    "fallback":{"model":"gore:block/raw","y":90}}}}}"#;

fn models(
    choices: &CompiledChoices,
    selected: &SelectedModels,
    values: &ModelValues,
) -> Vec<String> {
    let mut out = Vec::new();
    choices
        .for_each_with(selected, &mut LegacyRandom::new(7), values, |v| {
            out.push(format!("{}@{}", v.model, v.rotations[1]))
        })
        .unwrap();
    out
}

/// A `sunrise:select` variant reads its property, cases (one value or several) and fallback, and
/// the definition names the properties it reads.
#[test]
fn a_select_variant_reads_property_cases_and_fallback() {
    let definition = BlockStateDefinition::from_json(SELECT).unwrap();
    assert_eq!(definition.select_properties(), ["gore:level"]);
    let VariantSet::Select(select) = &definition.variants.as_ref().unwrap()[0].1 else {
        panic!("a select");
    };
    assert_eq!(select.property, "gore:level");
    assert_eq!(select.cases.len(), 2);
    assert_eq!(select.cases[1].when, ["low", "mid"]);
    let VariantSet::Single(raw) = &*select.fallback else {
        panic!("a single fallback");
    };
    assert_eq!(
        (raw.model.as_str(), raw.rotations),
        ("gore:block/raw", [0, 1, 0])
    );
    // The same select reads inside a multipart's apply.
    let multipart = r#"{"multipart":[{"apply":{"sunrise:select":{"property":"gore:level",
        "cases":[{"when":"off","apply":{"model":"gore:block/sealed"}}],
        "fallback":{"model":"gore:block/raw"}}}}]}"#;
    let definition = BlockStateDefinition::from_json(multipart).unwrap();
    assert_eq!(definition.select_properties(), ["gore:level"]);
    let mut every = Vec::new();
    definition.multipart.as_ref().unwrap()[0]
        .variant
        .each_variant(&mut |v| every.push(v.model.clone()));
    assert_eq!(every, ["gore:block/sealed", "gore:block/raw"]);
    // A file with no select names no property.
    let plain =
        BlockStateDefinition::from_json(r#"{"variants":{"":{"model":"block/a"}}}"#).unwrap();
    assert!(plain.select_properties().is_empty());
}

/// A select that doesn't read as one refuses the whole file, never half of it.
#[test]
fn a_malformed_select_refuses_the_file() {
    let select = |body: &str| format!(r#"{{"variants":{{"":{{"sunrise:select":{body}}}}}}}"#);
    let arm = r#"{"model":"a/b"}"#;
    let cases = [
        // No property, a bad one, or no cases.
        format!(r#"{{"cases":[{{"when":"x","apply":{arm}}}],"fallback":{arm}}}"#),
        format!(
            r#"{{"property":"Bad Id","cases":[{{"when":"x","apply":{arm}}}],"fallback":{arm}}}"#
        ),
        format!(r#"{{"property":"m:p","cases":[],"fallback":{arm}}}"#),
        // No fallback, so a value no case holds would draw nothing.
        format!(r#"{{"property":"m:p","cases":[{{"when":"x","apply":{arm}}}]}}"#),
        // No `when`, an empty one, a non-string one, or the same value in two cases.
        format!(r#"{{"property":"m:p","cases":[{{"apply":{arm}}}],"fallback":{arm}}}"#),
        format!(r#"{{"property":"m:p","cases":[{{"when":[],"apply":{arm}}}],"fallback":{arm}}}"#),
        format!(r#"{{"property":"m:p","cases":[{{"when":3,"apply":{arm}}}],"fallback":{arm}}}"#),
        format!(
            r#"{{"property":"m:p","cases":[{{"when":"x","apply":{arm}}},{{"when":["y","x"],"apply":{arm}}}],"fallback":{arm}}}"#
        ),
        // A case without a model to apply, or whose model isn't an identifier.
        format!(r#"{{"property":"m:p","cases":[{{"when":"x"}}],"fallback":{arm}}}"#),
        format!(
            r#"{{"property":"m:p","cases":[{{"when":"x","apply":{{"model":"Bad Model"}}}}],"fallback":{arm}}}"#
        ),
        // A select inside a select.
        format!(
            r#"{{"property":"m:p","cases":[{{"when":"x","apply":{{"sunrise:select":{{"property":"m:q","cases":[{{"when":"y","apply":{arm}}}],"fallback":{arm}}}}}}}],"fallback":{arm}}}"#
        ),
    ];
    for body in cases {
        assert!(
            BlockStateDefinition::from_json(&select(&body)).is_err(),
            "{body}"
        );
    }
}

/// A select draws the case holding the property's value, else its fallback; a weighted arm
/// still draws by weight; and a definition with no select draws as it always did.
#[test]
fn a_select_chooses_by_the_current_property_value() {
    let definition = BlockStateDefinition::from_json(SELECT).unwrap();
    let choices = CompiledChoices::new(&definition).unwrap();
    let selected = SelectedModels::Variant(0);
    let with = |value: Option<&str>| {
        let values: ModelValues = value
            .map(|v| ("gore:level".to_owned(), v.to_owned()))
            .into_iter()
            .collect();
        models(&choices, &selected, &values)
    };
    assert_eq!(with(Some("off")), ["gore:block/sealed@0"]);
    assert_eq!(with(None), ["gore:block/raw@1"]);
    assert_eq!(with(Some("other")), ["gore:block/raw@1"]);
    for value in ["low", "mid"] {
        let drawn = with(Some(value));
        assert!(
            drawn == ["gore:block/part_a@0"] || drawn == ["gore:block/part_b@0"],
            "{drawn:?}"
        );
    }
    // A select is no single variant: the mesher takes the random path for it.
    assert!(choices.single_variant(&selected).is_none());
    assert_eq!(choices.properties(&selected), ["gore:level"]);
    assert_eq!(
        choices.particle_variant(&selected).unwrap().model,
        "gore:block/raw"
    );
    let mut every = Vec::new();
    choices
        .each_alternative(&selected, |v| every.push(v.model.as_str()))
        .unwrap();
    assert_eq!(
        every,
        [
            "gore:block/sealed",
            "gore:block/part_a",
            "gore:block/part_b",
            "gore:block/raw"
        ]
    );
    // Without a select the values change nothing and no property is read.
    let plain = BlockStateDefinition::from_json(
        r#"{"variants":{"":[{"model":"a/b","weight":1},{"model":"a/c","weight":3}]}}"#,
    )
    .unwrap();
    let choices = CompiledChoices::new(&plain).unwrap();
    assert!(choices.properties(&selected).is_empty());
    let values: ModelValues = [("gore:level".to_owned(), "off".to_owned())].into();
    for seed in 0..32 {
        let draw = |values: &ModelValues| {
            let mut out = Vec::new();
            choices
                .for_each_with(&selected, &mut LegacyRandom::new(seed), values, |v| {
                    out.push(v.model.clone())
                })
                .unwrap();
            out
        };
        let mut plain_draw = Vec::new();
        choices
            .for_each(&selected, &mut LegacyRandom::new(seed), |v| {
                plain_draw.push(v.model.clone())
            })
            .unwrap();
        assert_eq!(draw(&values), plain_draw);
    }
}
