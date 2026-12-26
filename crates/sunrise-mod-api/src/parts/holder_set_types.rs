//! Startup authoring, validation, and freeze for mod-declared holder set kinds
//! (`neoforge:holder_set_type`).
use super::*;
use crate::Identifier;

impl HolderSetTypesRegistrar for PartRegistrar {
    fn register_holder_set_type_erased(
        &mut self,
        id: &Identifier,
        kind: Arc<dyn mod_vocab::__private::ErasedHolderSetKind>,
    ) {
        if id.namespace() == "minecraft"
            || id.namespace() == "neoforge"
            || mod_vocab::__private::is_builtin_holder_set_type(id)
        {
            self.refused.push(format!(
                "mod {} cannot register holder set type {id}: reserved or built-in ID",
                self.mod_id
            ));
            return;
        }
        if !crate::load_state::owns_namespace(self.mod_id, id.namespace()) {
            self.refused.push(format!(
                "mod {} registered holder set type {id:?} in foreign namespace {:?}",
                self.mod_id,
                id.namespace()
            ));
            return;
        }
        if self.declaration_side_not_both(id.as_str()) {
            self.refused.push(format!(
                "mod {} cannot register holder set type {id:?} into synced {} from a non-both-side package",
                self.mod_id,
                crate::HOLDER_SET_TYPES_REGISTRY
            ));
            return;
        }
        if let Some(existing) = self
            .holder_set_types
            .iter()
            .find(|existing| existing.id == *id)
        {
            self.refused.push(format!(
                "holder set type {id} registered by both {} and {}",
                existing.owner_mod, self.mod_id
            ));
            return;
        }
        let callback_owner = mod_vocab::__private::parts_installation::callback_owner_for_index(
            self.mod_id,
            self.mod_index,
        );
        self.holder_set_types
            .push(mod_vocab::__private::RegisteredHolderSetKind::new(
                id.clone(),
                self.mod_id,
                callback_owner,
                kind,
            ));
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        DatapackValue, HolderSetError, HolderSetKind, HolderSetLookup, HookId, Hooks, Identifier,
        ModEntry, PackageInfo, PackageKind, Registrar, RegistrationContext, Side, Wire,
    };

    #[derive(Clone, Debug, PartialEq, Eq, Wire)]
    struct EmptyConfig;

    struct DummyKind;
    impl HolderSetKind for DummyKind {
        type Config = EmptyConfig;

        fn decode(&self, _: &DatapackValue) -> Result<Self::Config, HolderSetError> {
            Ok(EmptyConfig)
        }

        fn resolve(
            &self,
            _: &Self::Config,
            _: &dyn HolderSetLookup,
        ) -> Result<Vec<Identifier>, HolderSetError> {
            Ok(Vec::new())
        }
    }

    fn install_with(mods: Vec<ModEntry>) -> Result<(), Vec<String>> {
        crate::parts::install_parts(&mods, &crate::parts::tests::rule_schema(), |_| false)
    }

    #[test]
    fn valid_holder_set_type_registers_and_appears_in_directory() {
        struct Provider;
        impl Hooks for Provider {
            fn subscribed(&self) -> &'static [Option<HookId>] {
                &[]
            }
            fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
                r.register_holder_set_type(
                    &Identifier::parse_namespaced("hs_provider:tag_without").unwrap(),
                    DummyKind,
                );
            }
        }
        let packages = vec![PackageInfo::new(
            "hs_provider".into(),
            "0.1.0".into(),
            PackageKind::Code,
            Side::Both,
            vec!["hs_provider".into()],
            vec![],
        )];
        crate::load_state::with_test_package_inventory(packages, || {
            install_with(vec![ModEntry::new("hs_provider", Box::new(Provider))]).unwrap();
            let dir = mod_vocab::__private::holder_set_type_directory();
            assert_eq!(dir.id(), crate::HOLDER_SET_TYPES_REGISTRY);
            assert!(dir.sync());
            assert!(dir.contains_id("neoforge:any"));
            assert!(dir.contains_id("neoforge:and"));
            assert!(dir.contains_id("neoforge:or"));
            assert!(dir.contains_id("neoforge:not"));
            assert!(dir.contains_id("hs_provider:tag_without"));
        });
    }

    #[test]
    fn reserved_foreign_duplicate_and_server_only_registrations_are_refused() {
        struct RegisterOne(&'static str);
        impl Hooks for RegisterOne {
            fn subscribed(&self) -> &'static [Option<HookId>] {
                &[]
            }
            fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
                r.register_holder_set_type(
                    &Identifier::parse_namespaced(self.0).unwrap(),
                    DummyKind,
                );
            }
        }

        // Reserved minecraft: and neoforge: IDs
        for reserved in ["neoforge:any", "neoforge:custom", "minecraft:custom"] {
            let err = install_with(vec![ModEntry::new(
                "bad_mod",
                Box::new(RegisterOne(reserved)),
            )])
            .unwrap_err();
            assert!(
                err.iter()
                    .any(|msg| msg.contains("bad_mod") && msg.contains(reserved)),
                "expected reserved refusal for {reserved}, got {err:?}"
            );
        }

        // Foreign namespace refused
        let packages = vec![PackageInfo::new(
            "mod_a".into(),
            "0.1.0".into(),
            PackageKind::Code,
            Side::Both,
            vec!["mod_a".into()],
            vec![],
        )];
        crate::load_state::with_test_package_inventory(packages, || {
            let err = install_with(vec![ModEntry::new(
                "mod_a",
                Box::new(RegisterOne("other_ns:kind")),
            )])
            .unwrap_err();
            assert!(
                err.iter()
                    .any(|msg| msg.contains("mod_a") && msg.contains("foreign namespace")),
                "expected foreign namespace refusal, got {err:?}"
            );
        });

        // Duplicate across two mods sharing a namespace refused naming both mods
        let shared_packages = vec![
            PackageInfo::new(
                "mod_a".into(),
                "0.1.0".into(),
                PackageKind::Code,
                Side::Both,
                vec!["shared".into()],
                vec![],
            ),
            PackageInfo::new(
                "mod_b".into(),
                "0.1.0".into(),
                PackageKind::Code,
                Side::Both,
                vec!["shared".into()],
                vec![],
            ),
        ];
        crate::load_state::with_test_package_inventory(shared_packages, || {
            let err = install_with(vec![
                ModEntry::new("mod_a", Box::new(RegisterOne("shared:kind"))),
                ModEntry::new("mod_b", Box::new(RegisterOne("shared:kind"))),
            ])
            .unwrap_err();
            assert!(
                err.iter().any(|msg| msg.contains("shared:kind")
                    && msg.contains("mod_a")
                    && msg.contains("mod_b")),
                "expected duplicate refusal, got {err:?}"
            );
        });

        // Server-only package refused from synced neoforge:holder_set_type
        let server_only = vec![PackageInfo::new(
            "srv_mod".into(),
            "0.1.0".into(),
            PackageKind::Code,
            Side::Server,
            vec!["srv_mod".into()],
            vec![],
        )];
        crate::load_state::with_test_package_inventory(server_only, || {
            let err = install_with(vec![ModEntry::new(
                "srv_mod",
                Box::new(RegisterOne("srv_mod:kind")),
            )])
            .unwrap_err();
            assert!(
                err.iter()
                    .any(|msg| msg.contains("srv_mod")
                        && msg.contains(crate::HOLDER_SET_TYPES_REGISTRY)),
                "expected server-only refusal, got {err:?}"
            );
        });
    }
}
