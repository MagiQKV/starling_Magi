//! Prepared-resource coverage for local and synced damage-resistance queries
//! (zero-allocation counting runs in `sunrise-client-lib`, where `allocation_probe::Allocator` is installed).
use super::*;

#[test]
#[ignore = "daily"]
fn effective_damage_resistance_queries_match_local_and_synced_registries() {
    let root = crate::prepared_test_root::prepared_root(&[
        sunrise_core::prepared_test_support::SERVER_INPUTS,
    ]);
    let defaults = sunrise_world::item_defaults::read(&root).unwrap();
    let damage = crate::health::HealthResources::load(&root).unwrap();
    let mut synced = sunrise_protocol::registry::Dynamic::default();
    let mut synced_entries = Vec::new();
    let mut synced_tags = std::collections::HashMap::<String, Vec<i32>>::new();
    for (id, def) in damage.damage.entries() {
        let wire_id = synced_entries.len() as i32;
        synced_entries.push((def.name.clone(), None));
        for tag in damage.damage.tags() {
            if damage.damage.in_tag(id, tag) {
                synced_tags.entry(tag.to_owned()).or_default().push(wire_id);
            }
        }
    }
    if let Some(in_fire_id) = synced_entries
        .iter()
        .position(|(name, _)| name == "minecraft:in_fire")
    {
        synced_tags
            .entry("example:heat".to_owned())
            .or_default()
            .push(in_fire_id as i32);
    }
    synced
        .registries
        .insert("minecraft:damage_type".to_owned(), synced_entries);
    synced
        .tags
        .insert("minecraft:damage_type".to_owned(), synced_tags);
    let stacks = [
        r#"{id:"minecraft:netherite_sword",count:1}"#,
        r#"{id:"minecraft:netherite_sword",count:1,components:{"!minecraft:damage_resistant":{}}}"#,
        r##"{id:"minecraft:stone",count:1,components:{"minecraft:damage_resistant":{types:"#minecraft:panic_environmental_causes"}}}"##,
        r##"{id:"minecraft:stick",count:1,components:{"minecraft:damage_resistant":{types:"#example:heat"}}}"##,
        r#"{id:"minecraft:nether_star",count:1}"#,
        r#"{id:"minecraft:nether_star",count:1,components:{"!minecraft:damage_resistant":{}}}"#,
        r##"{id:"minecraft:diamond",count:1,components:{"minecraft:damage_resistant":{types:"#minecraft:is_explosion"}}}"##,
    ]
    .map(|input| crate::item_data::parse_stack(input).unwrap().unwrap());
    let query =
        |synced_reg: Option<&sunrise_protocol::registry::Dynamic>, idx: usize, name: &str| {
            let stack = &stacks[idx];
            let default = defaults
                .entries()
                .get(stack.item.as_ref())
                .and_then(|components| components.get("minecraft:damage_resistant"));
            stack_can_be_hurt_by_with_synced(default, &damage.damage, synced_reg, stack, name)
        };
    for synced_reg in [None, Some(&synced)] {
        // Default netherite sword resists fire/lava but not cactus/explosion.
        assert_eq!(query(synced_reg, 0, "minecraft:in_fire"), Some(false));
        assert_eq!(query(synced_reg, 0, "minecraft:lava"), Some(false));
        assert_eq!(query(synced_reg, 0, "minecraft:cactus"), Some(true));
        assert_eq!(query(synced_reg, 0, "minecraft:explosion"), Some(true));
        // Removing minecraft:damage_resistant makes netherite sword burnable.
        assert_eq!(query(synced_reg, 1, "minecraft:in_fire"), Some(true));
        assert_eq!(query(synced_reg, 1, "minecraft:lava"), Some(true));
        // Built-in tag patches resolve identically against local and synced registries.
        assert_eq!(query(synced_reg, 2, "minecraft:in_fire"), Some(false));
        assert_eq!(query(synced_reg, 2, "minecraft:cactus"), Some(false));
        assert_eq!(query(synced_reg, 2, "minecraft:explosion"), Some(true));
        // Default nether star resists explosions; removing damage_resistant exposes it.
        assert_eq!(query(synced_reg, 4, "minecraft:explosion"), Some(false));
        assert_eq!(query(synced_reg, 4, "minecraft:in_fire"), Some(true));
        assert_eq!(query(synced_reg, 5, "minecraft:explosion"), Some(true));
        // Patched explosion resistance on diamond.
        assert_eq!(query(synced_reg, 6, "minecraft:explosion"), Some(false));
        assert_eq!(query(synced_reg, 6, "minecraft:in_fire"), Some(true));
    }
    // Synced-only tag `#example:heat` only resists `minecraft:in_fire` when synced tags are present,
    // and pre-resolved `ResolvedDamageType` matches `stack_can_be_hurt_by_with_synced` on every stack.
    assert_eq!(query(None, 3, "minecraft:in_fire"), Some(true));
    assert_eq!(query(Some(&synced), 3, "minecraft:in_fire"), Some(false));
    assert_eq!(query(Some(&synced), 3, "minecraft:cactus"), Some(true));
    assert_eq!(
        query(Some(&synced), 3, "minecraft:lightning_bolt"),
        Some(true)
    );
    let resolved_in_fire = ResolvedDamageType::from_synced(&synced, "minecraft:in_fire").unwrap();
    for (idx, stack) in stacks.iter().enumerate() {
        let default = defaults
            .entries()
            .get(stack.item.as_ref())
            .and_then(|components| components.get("minecraft:damage_resistant"));
        assert_eq!(
            stack_can_be_hurt_by_resolved(default, &resolved_in_fire, stack, "minecraft:in_fire"),
            query(Some(&synced), idx, "minecraft:in_fire"),
            "pre-resolved in_fire membership must match synced query for stack {idx}"
        );
    }
}
