//! Two separately built native mods prove mod-registered holder set kinds (`neoforge:holder_set_type`,
//! sunrise#5141):
//! - `hs_provider` registers `hs_provider:tag_without` (config decoded from `DatapackValue`,
//!   transported over `Wire`, resolving a bound tag minus a nested holder-set operand).
//! - `hs_consumer` depends on `hs_provider`, declares a datapack registry with a `minecraft:block`
//!   `HolderSet` field, and proves:
//!   1. `neoforge:holder_set_type` contains built-ins + `hs_provider:tag_without`,
//!   2. a custom set resolves `stone` and excludes `dirt`,
//!   3. a defined empty tag (`#hs_consumer:empty_blocks`) succeeds with an empty set,
//!   4. a real `/reload` updating `#hs_consumer:base_blocks` changes membership (`cobblestone`),
//!   5. a failed candidate reload referencing a missing tag (`#hs_consumer:nonexistent_tag`) is
//!      refused and leaves the previous generation usable.

use std::fs;
use sunrise_mod_package::Package;

#[path = "support/own_sdk.rs"]
mod own_sdk;

use own_sdk::{OwnSdkScratch, record, run_game, server_profile, write_file};

const PROVIDER_SOURCE: &str = r#"
use std::collections::BTreeSet;

#[derive(Default)]
struct HsProvider;

#[derive(Clone, Debug, PartialEq, mod_api::Wire)]
struct TagWithoutConfig {
    tag: mod_api::Identifier,
    without: mod_api::DatapackValue,
}

struct TagWithoutKind;
impl mod_api::HolderSetKind for TagWithoutKind {
    type Config = TagWithoutConfig;

    fn decode(
        &self,
        data: &mod_api::DatapackValue,
    ) -> Result<Self::Config, mod_api::HolderSetError> {
        let tag_str = data
            .get("tag")
            .and_then(mod_api::DatapackValue::as_text)
            .ok_or_else(|| mod_api::HolderSetError::field("tag", "expected tag string"))?;
        let tag = mod_api::Identifier::parse_namespaced(tag_str.trim_start_matches('#'))
            .ok_or_else(|| {
                mod_api::HolderSetError::field("tag", format!("invalid tag {tag_str:?}"))
            })?;
        let without = data
            .get("without")
            .cloned()
            .ok_or_else(|| mod_api::HolderSetError::field("without", "missing nested operand"))?;
        Ok(TagWithoutConfig { tag, without })
    }

    fn resolve(
        &self,
        config: &Self::Config,
        lookup: &dyn mod_api::HolderSetLookup,
    ) -> Result<Vec<mod_api::Identifier>, mod_api::HolderSetError> {
        let members = lookup.tag(&config.tag)?;
        let excluded: BTreeSet<mod_api::Identifier> =
            lookup.resolve_nested(&config.without)?.into_iter().collect();
        Ok(members
            .into_iter()
            .filter(|id| !excluded.contains(id))
            .collect())
    }
}

#[mod_api::sunrise_mod]
impl mod_api::Hooks for HsProvider {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        r.register_holder_set_type(
            &mod_api::Identifier::parse_namespaced("hs_provider:tag_without").unwrap(),
            TagWithoutKind,
        );
    }
}
"#;

const CONSUMER_SOURCE: &str = r###"
#[derive(Default)]
struct HsConsumer;

#[mod_api::sunrise_mod]
impl mod_api::Hooks for HsConsumer {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        r.declare_datapack_registry(
            "hs_consumer:block_rule",
            mod_api::DatapackRegistrySync::Required,
            vec![mod_api::DatapackField::required(
                "allowed",
                mod_api::DatapackFieldKind::HolderSet {
                    registry: "minecraft:block".into(),
                },
            )],
        )
        .expect("declare hs_consumer:block_rule");
    }

    fn server_started(
        &self,
        host: &mut dyn mod_api::ServerHost,
        _: &mut mod_api::ServerStartedEvent,
    ) {
        let mut level = None;
        let _ = host.levels().visit_levels(&mut |l| {
            level = Some(l);
            std::ops::ControlFlow::Break(())
        });
        let level = level.expect("overworld level");
        let stone = host.block_key("minecraft:stone").expect("stone");
        let dirt = host.block_key("minecraft:dirt").expect("dirt");
        let cobble = host.block_key("minecraft:cobblestone").expect("cobblestone");

        let read_set = |host: &dyn mod_api::ServerHost, id: &str| -> Option<mod_api::HolderSetValue> {
            let mut out = None;
            let _ = level.datapack_read(host, "hs_consumer:block_rule", id, &mut |entry| {
                out = entry
                    .get("allowed")
                    .and_then(mod_api::DatapackValue::as_holder_set);
            });
            out
        };

        let has_kind = host
            .registry_entry(mod_api::HOLDER_SET_TYPES_REGISTRY, "hs_provider:tag_without")
            .is_some();
        let has_any = host
            .registry_entry(mod_api::HOLDER_SET_TYPES_REGISTRY, "neoforge:any")
            .is_some();
        assert!(has_kind && has_any, "neoforge:holder_set_type missing entries");

        let primary = read_set(host, "hs_consumer:primary").expect("primary rule");
        assert_eq!(primary.contains(host, stone), Ok(true));
        assert_eq!(primary.contains(host, dirt), Ok(false));
        assert_eq!(primary.contains(host, cobble), Ok(false));

        let empty_ok = read_set(host, "hs_consumer:empty_ok").expect("empty_ok rule");
        assert_eq!(empty_ok.contains(host, stone), Ok(false));
        assert_eq!(empty_ok.contains(host, dirt), Ok(false));

        // Stage a datapack tag update replacing #hs_consumer:base_blocks -> [cobblestone, dirt]
        let pack = std::path::Path::new("world/datapacks/reload_tag_update");
        std::fs::create_dir_all(pack.join("data/hs_consumer/tags/block")).unwrap();
        std::fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"tag update","min_format":[121,0],"max_format":[121,0]}}"#,
        )
        .unwrap();
        std::fs::write(
            pack.join("data/hs_consumer/tags/block/base_blocks.json"),
            r#"{"replace":true,"values":["minecraft:cobblestone","minecraft:dirt"]}"#,
        )
        .unwrap();
        assert!(
            host.commands().run_command("reload"),
            "valid tag update reload must succeed"
        );

        // After tag reload: membership changed from stone -> cobblestone!
        let primary = read_set(host, "hs_consumer:primary").expect("reloaded primary");
        assert_eq!(primary.contains(host, cobble), Ok(true));
        assert_eq!(primary.contains(host, stone), Ok(false));
        assert_eq!(primary.contains(host, dirt), Ok(false));

        // Stage a broken candidate referencing a missing tag (#hs_consumer:nonexistent_tag).
        let pack = std::path::Path::new("world/datapacks/reload_missing_tag");
        std::fs::create_dir_all(pack.join("data/hs_consumer/hs_consumer/block_rule")).unwrap();
        std::fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"missing tag","min_format":[121,0],"max_format":[121,0]}}"#,
        )
        .unwrap();
        std::fs::write(
            pack.join("data/hs_consumer/hs_consumer/block_rule/bad_missing.json"),
            r##"{"allowed":{"type":"hs_provider:tag_without","tag":"#hs_consumer:nonexistent_tag","without":[]}}"##,
        )
        .unwrap();
        assert!(
            !host.commands().run_command("reload"),
            "missing-tag candidate reload must be refused"
        );

        // Failed candidate left previous generation intact and usable!
        let primary = read_set(host, "hs_consumer:primary").expect("previous gen primary");
        assert_eq!(primary.contains(host, cobble), Ok(true));
        assert_eq!(primary.contains(host, stone), Ok(false));
        assert!(
            read_set(host, "hs_consumer:bad_missing").is_none(),
            "missing-tag candidate must not have published"
        );
        println!("m2m_holder_sets ok=true");
        std::process::exit(0);
    }
}
"###;

#[test]
#[ignore = "daily"]
fn two_separately_built_mods_share_holder_set_kinds_and_reload() {
    let profile = server_profile();
    let scratch = OwnSdkScratch::new();

    // 1. hs_provider: built separately, registers hs_provider:tag_without.
    let provider = scratch.new_native_mod("hs_provider", PROVIDER_SOURCE);
    let provider_manifest = fs::read_to_string(provider.join("sunrise-mod.toml"))
        .unwrap()
        .replace("0.1.0", "1.0.0");
    fs::write(provider.join("sunrise-mod.toml"), provider_manifest).unwrap();
    let provider_smod = scratch.root().join("hs_provider.smod");
    fs::write(&provider_smod, Package::pack_directory(&provider).unwrap()).unwrap();

    // 2. hs_consumer: built separately, depends on hs_provider, uses hs_provider:tag_without.
    let consumer = scratch.new_native_mod("hs_consumer", CONSUMER_SOURCE);
    let consumer_manifest = fs::read_to_string(consumer.join("sunrise-mod.toml")).unwrap();
    fs::write(
        consumer.join("sunrise-mod.toml"),
        format!("{consumer_manifest}\n[dependencies]\nhs_provider = \"^1\"\n"),
    )
    .unwrap();
    write_file(
        &consumer.join("data/hs_consumer/tags/block/base_blocks.json"),
        r#"{"values":["minecraft:stone","minecraft:dirt"]}"#,
    );
    write_file(
        &consumer.join("data/hs_consumer/tags/block/empty_blocks.json"),
        r#"{"values":[]}"#,
    );
    write_file(
        &consumer.join("data/hs_consumer/hs_consumer/block_rule/primary.json"),
        r##"{"allowed":{"type":"hs_provider:tag_without","tag":"#hs_consumer:base_blocks","without":"minecraft:dirt"}}"##,
    );
    write_file(
        &consumer.join("data/hs_consumer/hs_consumer/block_rule/empty_ok.json"),
        r##"{"allowed":{"type":"hs_provider:tag_without","tag":"#hs_consumer:empty_blocks","without":[]}}"##,
    );

    let (app, _) = scratch.stage_dedicated_app(
        "both",
        &consumer,
        &[provider_smod.as_path()],
        &["--initSettings"],
    );
    assert_eq!(
        record(&app)["libraries"].as_array().unwrap().len(),
        2,
        "expected both hs_provider and hs_consumer built as separate native libraries"
    );
    let program = fs::read_to_string(app.join(".program")).unwrap();
    let stdout = run_game(scratch.root(), "both", &profile, &app, program.trim());
    assert!(
        stdout.contains("m2m_holder_sets ok=true"),
        "expected m2m_holder_sets ok=true, got:\n{stdout}"
    );
}
