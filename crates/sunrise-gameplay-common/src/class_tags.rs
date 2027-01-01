//! World-local generated class membership, shared by attachment and typed reads.
use std::collections::{HashMap, HashSet};
use sunrise_items::blocks::BlockFacts;
use sunrise_items::items::Items;
use sunrise_world::level::classes::{Class, is_generated_tag};

fn install_into<'a>(
    tags: &mut HashMap<String, HashSet<String>>,
    states: impl IntoIterator<Item = (&'a str, impl IntoIterator<Item = &'a str>)>,
) {
    tags.retain(|tag, _| {
        if is_generated_tag(tag) {
            log::warn!("Ignoring reserved generated block tag {tag}");
            false
        } else {
            true
        }
    });
    for class in Class::ALL {
        tags.insert(class.tag().to_owned(), HashSet::new());
    }
    let mut seen = sunrise_core::fast_hash::FxHashSet::default(); // LOOKUP
    for (block, chain) in states {
        if !seen.insert(block) {
            continue;
        }
        for name in chain {
            if let Some(class) = Class::from_java(name) {
                tags.get_mut(class.tag()).unwrap().insert(block.to_owned());
            }
        }
    }
}

pub fn merge<'a>(
    datapack: &HashMap<String, HashSet<String>>,
    states: impl IntoIterator<Item = (&'a str, impl IntoIterator<Item = &'a str>)>,
) -> HashMap<String, HashSet<String>> {
    let mut tags = datapack.clone();
    install_into(&mut tags, states);
    tags
}

/// Install generated membership into both views of the same tag table.
pub fn install(items: &mut Items, facts: &BlockFacts) {
    install_states(
        items,
        facts.states.iter().map(|state| {
            (
                state.name.as_ref(),
                state.classes.iter().map(|name| name.as_ref()),
            )
        }),
        sunrise_items::items::block_tag_state_names(facts),
    );
}

fn install_states<'a>(
    items: &mut Items,
    states: impl IntoIterator<Item = (&'a str, impl IntoIterator<Item = &'a str>)>,
    state_names: std::sync::Arc<[std::sync::Arc<str>]>,
) {
    install_into(&mut items.block_tags, states);
    items
        .block_tag_order
        .retain(|tag, _| !is_generated_tag(tag));
    for (tag, members) in &items.block_tags {
        if is_generated_tag(tag) {
            let mut members: Vec<_> = members.iter().cloned().collect();
            members.sort_unstable();
            items.block_tag_order.insert(tag.clone(), members);
        }
    }
    // The mob code's flags come from this map, and from these states.
    items.rebuild_block_tag_flags(state_names);
}

#[cfg(test)]
mod tests {
    use super::merge;
    use std::collections::{HashMap, HashSet};

    #[test]
    fn class_tags_include_mod_blocks_ancestors_and_deduplicate_states() {
        let datapack = HashMap::from([
            (
                "minecraft:fences".into(),
                HashSet::from(["minecraft:oak_fence".into()]),
            ),
            (
                "sunrise:class/fence".into(),
                HashSet::from(["demo:stone".into()]),
            ),
        ]);
        let mut states = vec![("minecraft:oak_fence", vec!["FenceBlock", "Block"])];
        states.extend((0..4).map(|_| ("demo:rail", vec!["FenceBlock", "Block"])));
        states.push(("demo:stone", vec!["Block"]));
        let tags = merge(&datapack, states.clone());
        assert_eq!(
            tags["sunrise:class/fence"],
            HashSet::from(["minecraft:oak_fence".into(), "demo:rail".into()])
        );
        assert_eq!(tags["sunrise:class/fence"].len(), 2);
        assert!(tags["sunrise:class/block"].contains("demo:rail"));
        assert!(!tags["sunrise:class/wall"].contains("demo:rail"));
        assert!(!tags["minecraft:fences"].contains("demo:rail"));
        let reloaded = merge(
            &HashMap::from([("minecraft:fences".into(), HashSet::new())]),
            states,
        );
        assert_eq!(reloaded["sunrise:class/fence"], tags["sunrise:class/fence"]);
        assert!(reloaded["minecraft:fences"].is_empty());
        let second = merge(&HashMap::new(), [("demo:stone", ["Block"])]);
        assert_eq!(second["sunrise:class/fence"].len(), 0);
    }

    #[test]
    fn install_scopes_class_tags_to_remote_view_without_mutating_base() {
        use super::install_states;
        use std::sync::Arc;
        use sunrise_items::items::{Items, TagRegistry};

        let states = [
            ("minecraft:oak_fence", ["FenceBlock", "Block"].as_slice()),
            ("minecraft:stone", ["Block"].as_slice()),
        ];
        let state_names: Arc<[Arc<str>]> = Arc::from([
            Arc::from("minecraft:oak_fence"),
            Arc::from("minecraft:stone"),
        ]);

        let mut base = Items::default();
        base.set_tags(
            TagRegistry::Block,
            HashMap::from([(
                "minecraft:climbable".into(),
                vec!["minecraft:ladder".into()],
            )]),
        );
        install_states(
            &mut base,
            states
                .iter()
                .map(|&(name, classes)| (name, classes.iter().copied())),
            Arc::clone(&state_names),
        );

        let mut remote = base.with_synced_tags(
            Some(HashMap::from([
                ("minecraft:climbable".into(), vec!["minecraft:stone".into()]),
                ("sunrise:class/fence".into(), vec!["minecraft:stone".into()]),
            ])),
            None,
            None,
        );
        install_states(
            &mut remote,
            states
                .iter()
                .map(|&(name, classes)| (name, classes.iter().copied())),
            state_names,
        );

        assert!(Arc::ptr_eq(&base.items, &remote.items));
        assert!(!Arc::ptr_eq(&base.block_tag_flags, &remote.block_tag_flags));
        assert!(remote.block_in_tag("minecraft:climbable", "minecraft:stone"));
        assert!(!base.block_in_tag("minecraft:climbable", "minecraft:stone"));
        assert!(remote.block_in_tag("sunrise:class/fence", "minecraft:oak_fence"));
        assert!(!remote.block_in_tag("sunrise:class/fence", "minecraft:stone"));
        assert_eq!(
            remote.block_tag_order["sunrise:class/fence"],
            vec!["minecraft:oak_fence"]
        );
    }
}
