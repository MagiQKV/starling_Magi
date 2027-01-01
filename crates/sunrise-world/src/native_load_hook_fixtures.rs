//! One installer for the world library test binary.
use super::*;
pub(crate) fn install() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        assert!(
            super::install(NativeLoadHooks {
                item_ability_default: |item, ability, tags| match ability {
                    "shears_dig" => item == "minecraft:shears",
                    "sword_sweep" => tags.contains("item", "minecraft:swords", item),
                    _ => false,
                },
                loot_table_load: |_, _, _| {},
                modify_default_components: |_, item, components| match item {
                    "a:raised" => {
                        components.insert("minecraft:max_stack_size".into(), 500.into());
                    }
                    "a:zero" => {
                        components.insert("minecraft:max_stack_size".into(), 0.into());
                    }
                    "a:huge" => {
                        components.insert("minecraft:max_stack_size".into(), u64::MAX.into());
                    }
                    "a:string" => {
                        components.insert("minecraft:max_stack_size".into(), "500".into());
                    }
                    "a:removed" => {
                        components.remove("minecraft:max_stack_size");
                    }
                    _ => {}
                },
                loot_registry: || None,
                loot_ability: |tool, ability, _tags, holds| {
                    if tool.item_id() == "test:grant" && ability == "shears_dig" {
                        *holds = true;
                    }
                    if tool.item_id() == "test:deny" {
                        *holds = false;
                    }
                },
            })
            .is_ok()
        );
    });
}
