//! Entity parts that only the mod declaring the entity type may attach, as a vanilla vehicle
//! class's own override answers for that class alone (`rider_position`).
use super::*;

/// Why a part of a single-registrant hook was refused at load.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SingleRegistrantRefusal {
    /// The entity type is not declared by any mod (a vanilla type, or none at all).
    Undeclared {
        hook: &'static str,
        entity: String,
        attached_by: &'static str,
    },
    /// The declaring mod already supplied the type's answer.
    Duplicate {
        hook: &'static str,
        entity: String,
        attached_by: &'static str,
    },
    /// Another mod declared the entity type.
    OtherMod {
        hook: &'static str,
        entity: String,
        declared_by: String,
        attached_by: &'static str,
    },
}

impl std::fmt::Display for SingleRegistrantRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Undeclared {
                hook,
                entity,
                attached_by,
            } => write!(
                f,
                "mod {attached_by} attached a {hook} part to {entity}, which no mod declares: \
                 only the declaring mod may"
            ),
            Self::Duplicate {
                hook,
                entity,
                attached_by,
            } => write!(
                f,
                "mod {attached_by} attached more than one {hook} part to {entity}"
            ),
            Self::OtherMod {
                hook,
                entity,
                declared_by,
                attached_by,
            } => write!(
                f,
                "mod {attached_by} attached a {hook} part to {entity}, which mod {declared_by} \
                 declares: only the declaring mod may"
            ),
        }
    }
}

impl PartRegistrar {
    /// Conflicting registrations for `hook`, in entity-id order.
    fn single_registrant_conflicts(
        &self,
        hook: crate::HookId,
        name: &'static str,
    ) -> Vec<SingleRegistrantRefusal> {
        let mut ids: Vec<_> = self.parts.entities.keys().collect();
        ids.sort_unstable();
        let mut refusals = Vec::new();
        for id in ids {
            let declared_by = self
                .general_entity_types
                .iter()
                .find(|declared| declared.id == **id)
                .map(|declared| declared.mod_id.as_str());
            let mut has_owner = false;
            for part in &self.parts.entities[id] {
                let subscribed = part
                    .part
                    .entity_subscribed()
                    .iter()
                    .flatten()
                    .any(|subscribed| *subscribed as usize == hook as usize);
                if !subscribed {
                    continue;
                }
                if declared_by == Some(part.mod_id) {
                    if has_owner {
                        refusals.push(SingleRegistrantRefusal::Duplicate {
                            hook: name,
                            entity: id.to_string(),
                            attached_by: part.mod_id,
                        });
                    }
                    has_owner = true;
                    continue;
                }
                refusals.push(match declared_by {
                    Some(declared_by) => SingleRegistrantRefusal::OtherMod {
                        hook: name,
                        entity: id.to_string(),
                        declared_by: declared_by.to_owned(),
                        attached_by: part.mod_id,
                    },
                    None => SingleRegistrantRefusal::Undeclared {
                        hook: name,
                        entity: id.to_string(),
                        attached_by: part.mod_id,
                    },
                });
            }
        }
        refusals
    }

    /// After every mod has registered, as the declaring mod may come after the one attaching:
    /// each entity type has at most one part for `hook`, attached by the declaring mod.
    pub(crate) fn refuse_single_registrant_conflicts(
        &mut self,
        hook: crate::HookId,
        name: &'static str,
    ) {
        let refusals = self.single_registrant_conflicts(hook, name);
        self.refused
            .extend(refusals.iter().map(ToString::to_string));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load_state::with_test_package_inventory;
    use crate::{PackageInfo, PackageKind};

    struct Places;
    #[mod_api::sunrise_part]
    impl crate::EntityPart for Places {
        fn rider_position(
            &self,
            _: &dyn crate::Host,
            _: &mut crate::RiderPositionEvent,
        ) -> Option<[f64; 3]> {
            None
        }
    }
    struct PlacesToo;
    #[mod_api::sunrise_part]
    impl crate::EntityPart for PlacesToo {
        fn rider_position(
            &self,
            _: &dyn crate::Host,
            _: &mut crate::RiderPositionEvent,
        ) -> Option<[f64; 3]> {
            None
        }
    }

    /// A mod that declares the general entity type `declares` (a bare name) and attaches its
    /// `rider_position` part to `attaches`, each when given.
    struct Registers {
        declares: Option<&'static str>,
        attaches: Option<&'static str>,
        second_kind: bool,
    }
    #[mod_api::__subscriptions]
    impl crate::Hooks for Registers {
        fn register(&self, r: &mut dyn crate::Registrar, _: &crate::RegistrationContext) {
            if let Some(name) = self.declares {
                r.declare_general_entity(
                    name,
                    crate::GeneralEntityCategory::Misc,
                    1.0,
                    1.0,
                    None,
                    crate::GeneralSavePolicy::Save,
                    true,
                    false,
                    false,
                    None,
                    8,
                    3,
                    1,
                    &[],
                )
                .unwrap();
            }
            match (self.attaches, self.second_kind) {
                (Some(id), false) => r.entity_part(id, Places),
                (Some(id), true) => r.entity_part(id, PlacesToo),
                (None, _) => {}
            }
        }
    }

    fn package(id: &str) -> PackageInfo {
        PackageInfo::new(
            id.to_owned(),
            "1".to_owned(),
            PackageKind::Code,
            crate::Side::Both,
            vec![id.to_owned()],
            vec![],
        )
    }

    fn install(amod: Registers, bmod: Registers) -> Result<(), Vec<String>> {
        crate::__private::initialize().unwrap();
        with_test_package_inventory(vec![package("amod"), package("bmod")], || {
            let entries = [
                ModEntry::new("amod", Box::new(amod)),
                ModEntry::new("bmod", Box::new(bmod)),
            ];
            crate::testing::with_mods(Vec::new().into(), || {
                crate::parts::install_parts(&entries, &crate::parts::tests::rule_schema(), |_| {
                    false
                })
            })
        })
    }

    fn mod_declaring_and_attaching(name: &'static str, attaches: &'static str) -> Registers {
        Registers {
            declares: Some(name),
            attaches: Some(attaches),
            second_kind: false,
        }
    }

    fn idle() -> Registers {
        Registers {
            declares: None,
            attaches: None,
            second_kind: false,
        }
    }

    #[test]
    fn only_the_declaring_mod_may_attach_a_rider_position_part() {
        install(mod_declaring_and_attaching("cart", "amod:cart"), idle())
            .expect("the declaring mod attaches its own part");
        let errors = install(
            mod_declaring_and_attaching("cart", "amod:cart"),
            Registers {
                declares: None,
                attaches: Some("amod:cart"),
                second_kind: true,
            },
        )
        .unwrap_err();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(
            errors[0],
            "mod bmod attached a rider_position part to amod:cart, which mod amod declares: \
             only the declaring mod may"
        );
        let errors = install(
            mod_declaring_and_attaching("cart", "minecraft:zombie"),
            idle(),
        )
        .unwrap_err();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(
            errors[0],
            "mod amod attached a rider_position part to minecraft:zombie, which no mod declares: \
             only the declaring mod may"
        );
    }
}
