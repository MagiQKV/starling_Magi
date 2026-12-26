//! Custom holder set kind example for the modding book.
use mod_api::{
    DatapackValue, HolderSetError, HolderSetKind, HolderSetLookup, Hooks, Identifier, Registrar,
    RegistrationContext, Wire,
};
use std::collections::BTreeSet;

// ANCHOR: register_kind
/// Configuration for `example:tag_without`, decoded from data and carried over `Wire`.
#[derive(Clone, Debug, PartialEq, Wire)]
pub struct TagWithoutConfig {
    pub tag: Identifier,
    pub without: DatapackValue,
}

/// Resolves every member of `#tag` except entries matched by the nested `without` holder set.
pub struct TagWithoutKind;

impl HolderSetKind for TagWithoutKind {
    type Config = TagWithoutConfig;

    fn decode(&self, data: &DatapackValue) -> Result<Self::Config, HolderSetError> {
        let raw_tag = data
            .get("tag")
            .and_then(DatapackValue::as_text)
            .ok_or_else(|| HolderSetError::field("tag", "expected a #tag string"))?;
        let tag = Identifier::parse_namespaced(raw_tag.trim_start_matches('#'))
            .ok_or_else(|| HolderSetError::field("tag", format!("invalid tag {raw_tag:?}")))?;
        let without = data
            .get("without")
            .cloned()
            .ok_or_else(|| HolderSetError::field("without", "missing nested holder set"))?;
        Ok(TagWithoutConfig { tag, without })
    }

    fn resolve(
        &self,
        config: &Self::Config,
        lookup: &dyn HolderSetLookup,
    ) -> Result<Vec<Identifier>, HolderSetError> {
        let members = lookup.tag(&config.tag)?;
        let excluded: BTreeSet<Identifier> = lookup
            .resolve_nested(&config.without)?
            .into_iter()
            .collect();
        Ok(members
            .into_iter()
            .filter(|id| !excluded.contains(id))
            .collect())
    }
}

#[derive(Default)]
pub struct ExampleHolderSetMod;

#[mod_api::sunrise_mod]
impl Hooks for ExampleHolderSetMod {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let id =
            Identifier::parse_namespaced("example:tag_without").expect("valid holder set kind id");
        r.register_holder_set_type(&id, TagWithoutKind);
    }
}
// ANCHOR_END: register_kind
