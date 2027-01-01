//! Borrow the item engine's authoritative merged tags during custom loot evaluation.
use crate::items::{Items, TagRegistry};
use sunrise_world::loot::ItemTagNames;

impl sunrise_world::loot::LootTags for Items {
    fn members(&self, registry: &str, tag: &str) -> Option<Vec<String>> {
        let registry = match registry {
            "item" => TagRegistry::Item,
            "block" => TagRegistry::Block,
            "fluid" => TagRegistry::Fluid,
            "entity_type" => TagRegistry::EntityType,
            "worldgen/biome" => TagRegistry::Biome,
            "enchantment" => TagRegistry::Enchantment,
            "instrument" => TagRegistry::Instrument,
            "worldgen/structure" => TagRegistry::Structure,
            "potion" => TagRegistry::Potion,
            "damage_type" => TagRegistry::DamageType,
            "world_clock" => TagRegistry::WorldClock,
            _ => return None,
        };
        self.tag_members(registry, tag).map(<[_]>::to_vec)
    }
    fn item_tag_names(&self) -> Option<&ItemTagNames> {
        self.item_tag_names.as_ref()
    }
    fn tags_containing(
        &self,
        registry: &str,
        id: &str,
    ) -> Option<Vec<sunrise_core::identifier::Identifier>> {
        let tag_registry = match registry {
            "item" => TagRegistry::Item,
            "block" => TagRegistry::Block,
            "fluid" => TagRegistry::Fluid,
            _ => return None,
        };
        if !self.tags_loaded(tag_registry) {
            return None;
        }
        self.tag_names(tag_registry)
            .filter(|name| {
                !(registry == "block" && sunrise_world::level::classes::is_generated_tag(name))
                    && self.contains(registry, name, id)
            })
            .map(|name| sunrise_core::identifier::Identifier::parse(name).ok())
            .collect()
    }
    fn contains(&self, registry: &str, tag: &str, id: &str) -> bool {
        match registry {
            "item" => self.item_tags.get(tag).is_some_and(|m| m.contains(id)),
            "block" => self.block_tags.get(tag).is_some_and(|m| m.contains(id)),
            "fluid" => self.fluid_tags.get(tag).is_some_and(|m| m.contains(id)),
            "entity_type" => self.entity_type_tags.contains(tag, id),
            _ => self
                .members(registry, tag)
                .is_some_and(|members| members.iter().any(|member| member == id)),
        }
    }
    /// The damage type registry and tags bound at the last reload
    /// ([`Items::bind_component_damage_catalog`], [`Items::bind_damage_registry`]).
    fn damage_type_in_tag(&self, damage_type: &str, tag: &str) -> Option<bool> {
        let types = &self
            .component_registry
            .by_registry
            .get("minecraft:damage_type")?
            .ids;
        if !types.iter().any(|id| id == damage_type) {
            return None;
        }
        Some(
            self.enchantments
                .damage_tags
                .get(tag)
                .is_some_and(|members| members.contains(damage_type)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use sunrise_world::loot::LootTags;

    #[test]
    fn loot_reads_use_current_registry_and_member_order() {
        let mut items = Items::for_tests(HashMap::new());
        for (kind, registry, member) in [
            (TagRegistry::Item, "item", "minecraft:stick"),
            (TagRegistry::Block, "block", "minecraft:stone"),
            (TagRegistry::Fluid, "fluid", "minecraft:water"),
            (TagRegistry::Biome, "worldgen/biome", "minecraft:plains"),
            (
                TagRegistry::Enchantment,
                "enchantment",
                "minecraft:unbreaking",
            ),
            (
                TagRegistry::Instrument,
                "instrument",
                "minecraft:ponder_goat_horn",
            ),
            (
                TagRegistry::Structure,
                "worldgen/structure",
                "minecraft:pillager_outpost",
            ),
            (TagRegistry::Potion, "potion", "minecraft:water"),
            (TagRegistry::DamageType, "damage_type", "minecraft:arrow"),
            (
                TagRegistry::WorldClock,
                "world_clock",
                "minecraft:overworld",
            ),
        ] {
            items.set_tags(
                kind,
                HashMap::from([("test:tag".into(), vec![member.into()])]),
            );
            assert_eq!(items.members(registry, "test:tag").unwrap(), [member]);
            assert!(items.contains(registry, "test:tag", member));
            assert!(!items.contains(registry, "test:missing", member));
        }
        items.set_tags(
            TagRegistry::Item,
            HashMap::from([(
                "test:tag".into(),
                vec!["minecraft:potion".into(), "minecraft:stick".into()],
            )]),
        );
        assert_eq!(
            items.members("item", "test:tag").unwrap(),
            ["minecraft:potion", "minecraft:stick"]
        );
        items.set_tags(TagRegistry::Item, HashMap::new());
        assert!(!items.contains("item", "test:tag", "minecraft:stick"));
        assert_eq!(
            items.members("block", "test:tag").unwrap(),
            ["minecraft:stone"]
        );
    }

    #[test]
    fn tags_containing_lists_block_and_fluid_tags_and_handles_unloaded_or_invalid_names() {
        use sunrise_core::identifier::Identifier;

        let mut items = Items::for_tests(HashMap::new());
        // Before authoritative tags are loaded, queries return None.
        assert_eq!(items.tags_containing("block", "minecraft:stone"), None);
        assert_eq!(items.tags_containing("fluid", "minecraft:water"), None);

        items.set_tags(
            TagRegistry::Block,
            HashMap::from([
                (
                    "minecraft:mineable/pickaxe".into(),
                    vec!["minecraft:stone".into(), "minecraft:granite".into()],
                ),
                (
                    "c:stones".into(),
                    vec!["minecraft:stone".into(), "minecraft:stone".into()],
                ),
                ("minecraft:logs".into(), vec!["minecraft:oak_log".into()]),
            ]),
        );
        items.set_tags(
            TagRegistry::Fluid,
            HashMap::from([
                ("minecraft:water".into(), vec!["minecraft:water".into()]),
                ("c:water".into(), vec!["minecraft:water".into()]),
            ]),
        );

        let mut stone_tags = items.tags_containing("block", "minecraft:stone").unwrap();
        stone_tags.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        assert_eq!(
            stone_tags,
            vec![
                Identifier::parse("c:stones").unwrap(),
                Identifier::parse("minecraft:mineable/pickaxe").unwrap(),
            ]
        );
        // A member in no tag returns an empty list once the registry is loaded.
        assert_eq!(
            items.tags_containing("block", "minecraft:dirt"),
            Some(Vec::new())
        );

        let mut water_tags = items.tags_containing("fluid", "minecraft:water").unwrap();
        water_tags.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        assert_eq!(
            water_tags,
            vec![
                Identifier::parse("c:water").unwrap(),
                Identifier::parse("minecraft:water").unwrap(),
            ]
        );
        assert_eq!(
            items.tags_containing("fluid", "minecraft:lava"),
            Some(Vec::new())
        );

        // Locally generated `sunrise:class/*` block tags stay hidden from `tags_containing`.
        items.set_tags(TagRegistry::Block, HashMap::new());
        items.block_tags.insert(
            "sunrise:class/fence".into(),
            std::collections::HashSet::from(["minecraft:oak_fence".into()]),
        );
        items.block_tag_order.insert(
            "sunrise:class/fence".into(),
            vec!["minecraft:oak_fence".into()],
        );
        assert!(items.contains("block", "sunrise:class/fence", "minecraft:oak_fence"));
        assert_eq!(
            items.tags_containing("block", "minecraft:oak_fence"),
            Some(Vec::new())
        );

        // A matching tag with an invalid identifier fails the whole read (no partial list).
        items.set_tags(
            TagRegistry::Block,
            HashMap::from([
                ("minecraft:valid".into(), vec!["minecraft:stone".into()]),
                ("INVALID TAG!".into(), vec!["minecraft:stone".into()]),
            ]),
        );
        assert_eq!(items.tags_containing("block", "minecraft:stone"), None);
    }
}
