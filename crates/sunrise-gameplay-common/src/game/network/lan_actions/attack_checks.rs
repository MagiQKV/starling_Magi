//! `ServerGamePacketListenerImpl.handleAttack`'s checks between the target's lookup and
//! `Player.attack`: the world border, the attack range, and the targets no player may attack.
use sunrise_protocol::packets::configuration::UpdateTags;

/// `AbstractArrow.isAttackable`: the arrow's type (`type_id`) is in
/// `#minecraft:redirectable_projectile`, as the server sent its tags to the players, a world's
/// data packs included. A type or a tag missing from the data counts as attackable, so no
/// player is kicked over data the server does not have.
pub fn arrow_attackable(tags: &UpdateTags, type_id: Option<i32>) -> bool {
    let Some(type_id) = type_id else {
        return true;
    };
    let tag = tags
        .registries
        .iter()
        .find(|r| r.registry == "minecraft:entity_type")
        .and_then(|r| {
            r.tags
                .iter()
                .find(|t| t.name == "minecraft:redirectable_projectile")
        });
    tag.is_none_or(|t| t.ids.contains(&type_id))
}

/// `AbstractArrow.isAttackable` for an entity of type `kind`: None unless `kind` is an
/// `AbstractArrow` (`projectiles::is_abstract_arrow`: an arrow, a spectral arrow, a trident or a
/// content mod's arrow type), else what `attackable` answers, [`arrow_attackable`] over the
/// synced tags. A content mod's type has its synced id after vanilla's (the content root's
/// `registries.json`), so its tag decides as a vanilla arrow's does. `attackable` runs for an
/// arrow only: any other target is excluded before the synced data is read.
pub fn arrow_kind_attackable(
    kind: &str,
    attackable: impl FnOnce() -> Option<bool>,
) -> Option<bool> {
    if !sunrise_sim::projectiles::is_abstract_arrow(kind) {
        return None;
    }
    attackable()
}

#[cfg(any(test, feature = "test-support"))]
pub mod tests {
    #[cfg(test)]
    use super::*;
    use std::sync::mpsc;
    #[cfg(test)]
    use sunrise_protocol::packets::configuration::{RegistryTags, TagEntry, UpdateTags};
    use sunrise_sim::lan::Out;

    #[cfg(test)]
    pub(in crate::game) fn tags(redirectable: &[i32]) -> UpdateTags {
        UpdateTags {
            registries: vec![RegistryTags {
                registry: "minecraft:entity_type".into(),
                tags: vec![TagEntry {
                    name: "minecraft:redirectable_projectile".into(),
                    ids: redirectable.to_vec(),
                }],
            }],
        }
    }

    #[cfg(test)]
    /// `AbstractArrow.isAttackable` reads the tag the players were sent: a data pack that
    /// puts arrows in `#minecraft:redirectable_projectile` makes them attackable, and a
    /// vanilla client then picks and attacks them, which must not kick.
    #[test]
    fn an_arrow_is_attackable_only_in_the_sent_redirectable_tag() {
        assert!(!arrow_attackable(&tags(&[30, 40]), Some(5)));
        assert!(arrow_attackable(&tags(&[5, 30, 40]), Some(5)));
        assert!(arrow_attackable(&tags(&[30]), None), "an unknown type");
        assert!(
            arrow_attackable(&UpdateTags { registries: vec![] }, Some(5)),
            "no entity type tags"
        );
    }

    /// A content mod's arrow type is an `AbstractArrow` to `isAttackable`: with its synced id
    /// it is attackable only in `#minecraft:redirectable_projectile`, as vanilla's arrow is,
    /// and a type that is no arrow is not asked. Its own process: the arrow types are set
    /// once per process.
    #[cfg(test)]
    #[test]
    #[ignore = "daily"]
    fn a_mod_arrow_type_is_attackable_only_in_the_sent_redirectable_tag() {
        crate::game::in_own_process(
            "game::lan_actions::attack_checks::tests::a_mod_arrow_type_is_attackable_only_in_the_sent_redirectable_tag",
            || {
                assert!(sunrise_sim::projectiles::register_arrow_types([(
                    "ruby:dart".into(),
                    "ruby:shaft".into(),
                    3.5
                )]));
                sunrise_sim::projectiles::bind_arrow_type_keys(|_| {
                    Some(mod_api::__private::entity_types::MARKER)
                })
                .unwrap();
                // The id the content root gives the type, after vanilla's.
                let id = |kind: &str| (kind == "ruby:dart").then_some(150);
                let sent = |ids: &'static [i32]| {
                    move || Some(arrow_attackable(&tags(ids), id("ruby:dart")))
                };
                assert_eq!(arrow_kind_attackable("ruby:dart", sent(&[30])), Some(false));
                assert_eq!(
                    arrow_kind_attackable("ruby:dart", sent(&[30, 150])),
                    Some(true)
                );
                assert_eq!(arrow_kind_attackable("ruby:shaft", sent(&[150])), None);
            },
        );
    }

    /// `AbstractArrow.isAttackable` is asked of arrows only: a target of any other type is
    /// excluded before the synced tags are read (a lock and a clone on the server).
    #[cfg(test)]
    #[test]
    fn a_target_that_is_no_arrow_never_reads_the_synced_tags() {
        for kind in ["minecraft:pig", "minecraft:player", "minecraft:snowball"] {
            assert_eq!(
                arrow_kind_attackable(kind, || panic!("{kind} read the synced tags")),
                None
            );
        }
        assert_eq!(
            arrow_kind_attackable("minecraft:spectral_arrow", || Some(false)),
            Some(false)
        );
    }

    pub fn disconnects(rx: &mpsc::Receiver<Out>) -> Vec<sunrise_core::nbt::Tag> {
        rx.try_iter()
            .filter_map(|out| match out {
                Out::Disconnect(reason) => Some(reason),
                _ => None,
            })
            .collect()
    }
}
