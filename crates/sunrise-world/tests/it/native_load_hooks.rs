use serde_json::{Map, Value, json};
use sunrise_core::identifier::Identifier;
use sunrise_world::{
    item_defaults, loot,
    loot::{
        bind::{GenerationSources, LootRegistry},
        kinds::RegistryKind,
    },
    native_load_context::{DataLoadOrigin, LoadContext, LoadInputs},
    native_load_hooks::{self, NativeLoadHooks},
    rows::{RegistryRows, RowRegistry},
};

struct NoSources;

impl RegistryRows for NoSources {
    fn row(&self, _: RowRegistry, _: &Identifier) -> Option<u32> {
        None
    }
    fn has_tag(&self, _: RowRegistry, _: &Identifier, _: u32) -> bool {
        false
    }
}

impl GenerationSources for NoSources {
    fn rows(&self) -> &dyn RegistryRows {
        self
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
        None
    }
}

#[test]
fn load_hooks_are_noops_before_install_and_use_first_callbacks_after() {
    let root = std::env::temp_dir().join(format!("sunrise-load-hooks-{}", std::process::id()));
    let context = LoadContext::new(
        DataLoadOrigin::ClientPreload,
        std::sync::Arc::new(LoadInputs::new(Default::default(), root.join("settings"))),
        [],
    );
    let server_context = context.for_load(DataLoadOrigin::ServerDataLoad, []);
    let mut table = json!({"markers":[]});
    let mut components = Map::new();
    loot::native_loot_table_load(&server_context, "table", &mut table);
    item_defaults::native_modify_default_components(&context, "item", &mut components);
    assert_eq!(table, json!({"markers":[]}));
    assert!(components.is_empty());

    let hooks = || NativeLoadHooks {
        item_ability_default: |_, _, _| false,
        loot_ability: |_, _, _, _| {},
        loot_table_load: |context, id, table| {
            assert_eq!(context.origin(), DataLoadOrigin::ServerDataLoad);
            if id == "minecraft:malformed" {
                *table = json!({"pools": [{"entries": [{
                    "type": "minecraft:tag",
                    "items": {"type": "neoforge:or", "values": 42}
                }]}]});
            } else if id == "minecraft:bad_codec" {
                table["modifier"] = json!({"type":"missing:codec"});
            } else {
                table["markers"].as_array_mut().unwrap().push(id.into());
            }
        },
        modify_default_components: |context, item, components| {
            assert_eq!(context.origin(), DataLoadOrigin::ClientPreload);
            components.insert("item".into(), Value::String(item.into()));
        },
        loot_registry: || None,
    };
    assert!(native_load_hooks::install(hooks()).is_ok());
    assert!(
        native_load_hooks::install(NativeLoadHooks {
            item_ability_default: |_, _, _| false,
            loot_ability: |_, _, _, _| {},
            loot_table_load: |_, _, table| *table = json!("second"),
            modify_default_components: |_, _, components| components.clear(),
            loot_registry: || None,
        })
        .is_err()
    );
    loot::native_loot_table_load(&server_context, "table", &mut table);
    item_defaults::native_modify_default_components(&context, "item", &mut components);
    assert_eq!(table, json!({"markers":["table"]}));
    assert_eq!(components["item"], json!("item"));

    // Client/shared loads keep raw tables; each server load gets exactly one
    // callback per table, even when the raw map is already cached.
    let dir = root.join("data/minecraft/loot_table");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(root.join("items.json"), r#"{"probe:token":{}}"#).unwrap();
    std::fs::write(dir.join("test.json"), r#"{"markers":[]}"#).unwrap();
    let item_data = item_defaults::ItemData::load(&root, context).unwrap();
    // The server loot load owns its context even when the item data came from a client preload.
    assert_eq!(
        item_data.defaults().entries()["probe:token"]["item"],
        "probe:token"
    );
    let raw = loot::shared_tables(&root, &loot::PackOverlay::NONE).unwrap();
    assert_eq!(raw["minecraft:test"], json!({"markers":[]}));
    let damage = sunrise_world::damage_source::Catalog::default();
    let load_server = || {
        loot::LootData::load_candidate_with_damage(
            &root,
            &loot::PackOverlay::NONE,
            item_data.defaults(),
            &damage,
            &[],
        )
        .and_then(|candidate| candidate.prepare(Some(&server_context), |_| {}, &NoSources))
    };
    let load_plain = || {
        loot::LootData::load(
            &root,
            &loot::PackOverlay::NONE,
            item_data.defaults(),
            |_| {},
            &NoSources,
        )
    };
    for _ in 0..2 {
        let server = load_server().unwrap();
        assert_eq!(
            server.tables()["minecraft:test"],
            json!({"markers":["minecraft:test"]})
        );
        assert_eq!(raw["minecraft:test"], json!({"markers":[]}));
    }
    // A malformed native replacement refuses the whole candidate, not just
    // the bad field, and leaves the previously usable table snapshot intact.
    std::fs::write(dir.join("malformed.json"), r#"{"markers":["original"]}"#).unwrap();
    let server = load_plain().unwrap();
    let error = load_server().err().unwrap().to_string();
    assert!(
        error.contains(
            "loot table minecraft:malformed.pools[0].entries[0].items: expected a holder set (id, #tag or list of ids), found an object"
        ),
        "{error}"
    );
    assert_eq!(
        server.tables()["minecraft:malformed"],
        json!({"markers":["original"]})
    );
    assert_eq!(server.tables()["minecraft:test"], json!({"markers":[]}));
    assert_eq!(raw["minecraft:test"], json!({"markers":[]}));
    std::fs::remove_file(dir.join("malformed.json")).unwrap();
    std::fs::write(dir.join("bad_codec.json"), r#"{"markers":[]}"#).unwrap();
    let server = load_plain().unwrap();
    let error = load_server().err().unwrap().to_string();
    assert!(
        error.contains(
            "loot table minecraft:bad_codec.modifier.type: unknown loot function type `missing:codec`"
        ),
        "{error}"
    );
    assert_eq!(
        server.tables()["minecraft:bad_codec"],
        json!({"markers":[]})
    );
    std::fs::remove_dir_all(&root).unwrap();
}
