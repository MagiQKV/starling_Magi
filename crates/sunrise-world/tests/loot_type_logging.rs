use serde_json::{Value, json};
use sunrise_core::identifier::Identifier;
use sunrise_world::loot::{
    access::{LootRegisteredCondition, LootRegisteredFunction},
    bind::{
        BindError, BindErrorKind, DecodedRule, GenerationSources, LootGeneration, LootRegistry,
        NamedFamily, NamedValues,
    },
    kinds::RegistryKind,
};
use sunrise_world::rows::{RegistryRows, RowRegistry};

struct NoRows;

impl RegistryRows for NoRows {
    fn row(&self, _: RowRegistry, _: &Identifier) -> Option<u32> {
        None
    }

    fn has_tag(&self, _: RowRegistry, _: &Identifier, _: u32) -> bool {
        false
    }
}

struct Sources<'a> {
    registry: &'a dyn LootRegistry,
}

impl GenerationSources for Sources<'_> {
    fn rows(&self) -> &dyn RegistryRows {
        &NoRows
    }

    fn has_entry(&self, _: RegistryKind, _: &Identifier) -> bool {
        false
    }

    fn has_tag(&self, _: RegistryKind, _: &Identifier) -> bool {
        false
    }

    fn has_row_tag(&self, _: RowRegistry, _: &Identifier) -> bool {
        false
    }

    fn has_param_set(&self, _: &Identifier) -> bool {
        false
    }

    fn registered(&self) -> Option<&dyn LootRegistry> {
        Some(self.registry)
    }
}

/// A mod registry whose `test:broken` kind is known and refuses its data at decode.
struct Refusing;

impl LootRegistry for Refusing {
    fn contains(&self, kind: &str, _: bool) -> bool {
        kind == "test:broken"
    }

    fn conditional(&self, _: &str) -> bool {
        false
    }

    fn decode_function(
        &self,
        _: &str,
        _: &Value,
    ) -> Result<DecodedRule<dyn LootRegisteredFunction>, String> {
        Err("mod test: function refused".into())
    }

    fn decode_condition(
        &self,
        _: &str,
        _: &Value,
    ) -> Result<DecodedRule<dyn LootRegisteredCondition>, String> {
        Err("mod test: condition refused".into())
    }
}

/// A mod registry that knows no kind at all.
struct Unregistered;

impl LootRegistry for Unregistered {
    fn contains(&self, _: &str, _: bool) -> bool {
        false
    }

    fn conditional(&self, _: &str) -> bool {
        false
    }

    fn decode_function(
        &self,
        _: &str,
        _: &Value,
    ) -> Result<DecodedRule<dyn LootRegisteredFunction>, String> {
        Err("unregistered".into())
    }

    fn decode_condition(
        &self,
        _: &str,
        _: &Value,
    ) -> Result<DecodedRule<dyn LootRegisteredCondition>, String> {
        Err("unregistered".into())
    }
}

fn refusal(family: NamedFamily, id: &str, value: Value, registry: &dyn LootRegistry) -> BindError {
    let mut named = NamedValues::default();
    named.insert(family, &Identifier::parse(id).unwrap(), value);
    match LootGeneration::bind(&named, &Sources { registry }) {
        Ok(_) => panic!("{id} must not bind"),
        Err(error) => error,
    }
}

#[test]
fn refused_registered_modifier_names_its_entry_kind_and_reason() {
    let error = refusal(
        NamedFamily::Modifier,
        "test:mod",
        json!({"type": "test:broken"}),
        &Refusing,
    );
    assert!(error.path.contains("test:mod"), "{error:?}");
    assert_eq!(
        error.kind,
        BindErrorKind::Registered {
            kind: "test:broken".into(),
            reason: "mod test: function refused".into(),
        }
    );
}

#[test]
fn refused_registered_predicate_names_its_entry_kind_and_reason() {
    let error = refusal(
        NamedFamily::Predicate,
        "test:pred",
        json!({"type": "test:broken"}),
        &Refusing,
    );
    assert!(error.path.contains("test:pred"), "{error:?}");
    assert_eq!(
        error.kind,
        BindErrorKind::Registered {
            kind: "test:broken".into(),
            reason: "mod test: condition refused".into(),
        }
    );
}

#[test]
fn unknown_registered_predicate_type_names_the_condition_label() {
    let error = refusal(
        NamedFamily::Predicate,
        "test:pred",
        json!({"type": "test:broken"}),
        &Unregistered,
    );
    assert_eq!(
        error.kind,
        BindErrorKind::UnknownKind {
            registry: "loot condition type",
            id: "test:broken".into(),
        }
    );
}
