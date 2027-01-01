//! Two separately built native mods prove data maps (one `DataMap` trait for built-in keys
//! and custom-registry `EntryKey<T>`, mergers, partial removers, and `Registrar` load
//! conditions) end-to-end (#1097, #1199):
//!
//! 1. `chemlib` (library mod `1.0.0`):
//!    - defines `pub struct Gas`, `pub const GASES: RegistryKey<Gas>`, and
//!      `impl CustomRegistryEntry for Gas`;
//!    - defines and registers two maps through the same `DataMap` trait and
//!      `r.register_data_map(...)`:
//!      - `FuelMap` (`type Entry = ItemKey`, id `"chemlib:fuel"`, `DataMapSync::Required`,
//!        custom `merge` + `remove_partial`);
//!      - `GasHeatMap` (`type Entry = EntryKey<Gas>`, id `"chemlib:gas_heat"`,
//!        `DataMapSync::Optional`);
//!    - registers custom load condition `chemlib:has_gas` via `r.register_load_condition`;
//!    - ships base `data/chemlib/data_maps/item/fuel.json`.
//! 2. `boiler` (dependent mod):
//!    - registers `boiler:steam` in `chemlib::GASES`;
//!    - ships `data/chemlib/data_maps/item/fuel.json` (merging into and partially removing
//!      `chemlib`'s entries) and `data/chemlib/data_maps/chemlib/gas/gas_heat.json`
//!      (attaching heat data to `boiler:steam`, filtered by `chemlib:has_gas`);
//!    - verifies `coal_key.data(host, &chemlib::FuelMap)`, `stick_key.data(host, &chemlib::FuelMap)`,
//!      `steam_key.data(host, &chemlib::GasHeatMap)`, `oxygen_key.data(host, &chemlib::GasHeatMap)`,
//!      and `ReloadContext::data_map(&steam_key, &chemlib::GasHeatMap)` in `data_maps_updated`,
//!      then drives a real `/reload` from `server_tick` over a newly written world datapack
//!      override and checks the updated rows and second `ServerReload` callback.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use sunrise_mod_package::Package;

#[path = "support/own_sdk.rs"]
mod own_sdk;

use own_sdk::{passed, run_game, server_profile, write_file};

const CHEMLIB_SOURCE: &str = r#"
use mod_api::{
    ConditionError, CustomRegistryEntry, DataMap, DataMapContext, DataMapSync, EntryKey, Hooks,
    Identifier, ItemKey, LoadCondition, Registrar, RegistrationContext, RegistryKey,
    RegistryOptions, Tag,
};
use std::sync::OnceLock;

#[derive(Debug, PartialEq, Eq)]
pub struct Gas {
    pub color: u32,
    pub toxic: bool,
}

pub const GASES: RegistryKey<Gas> = RegistryKey::new("chemlib:gas");

impl CustomRegistryEntry for Gas {
    const REGISTRY: RegistryKey<Self> = GASES;
}

static OXYGEN: OnceLock<EntryKey<Gas>> = OnceLock::new();

pub fn oxygen_key() -> EntryKey<Gas> {
    *OXYGEN.get().expect("chemlib registered oxygen")
}

pub struct FuelMap;

impl DataMap for FuelMap {
    type Entry = ItemKey;
    type Value = Vec<i32>;

    fn id(&self) -> &str {
        "chemlib:fuel"
    }

    fn decode(&self, value: &Tag) -> Option<Vec<i32>> {
        let Tag::List(items) = value else {
            return None;
        };
        items
            .iter()
            .map(|item| match item {
                Tag::Int(n) => Some(*n),
                _ => None,
            })
            .collect()
    }

    fn sync(&self) -> DataMapSync {
        DataMapSync::Required
    }

    fn merge(
        &self,
        _context: &dyn DataMapContext,
        _entry: &Identifier,
        existing: &Tag,
        incoming: &Tag,
    ) -> Result<Tag, String> {
        match (existing, incoming) {
            (Tag::List(a), Tag::List(b)) => {
                let mut merged = a.clone();
                merged.extend(b.iter().cloned());
                Ok(Tag::List(merged))
            }
            _ => Err("expected list values for chemlib:fuel".into()),
        }
    }

    fn remove_partial(
        &self,
        _context: &dyn DataMapContext,
        _entry: &Identifier,
        existing: &Tag,
        remover: &Tag,
    ) -> Result<Option<Tag>, String> {
        match (existing, remover) {
            (Tag::List(items), Tag::Int(drop_val)) => {
                let kept: Vec<Tag> = items
                    .iter()
                    .filter(|item| !matches!(item, Tag::Int(v) if v == drop_val))
                    .cloned()
                    .collect();
                if kept.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(Tag::List(kept)))
                }
            }
            _ => Err("expected list value and int remover for chemlib:fuel".into()),
        }
    }
}

pub struct GasHeatMap;

impl DataMap for GasHeatMap {
    type Entry = EntryKey<Gas>;
    type Value = i32;

    fn id(&self) -> &str {
        "chemlib:gas_heat"
    }

    fn decode(&self, value: &Tag) -> Option<i32> {
        match value {
            Tag::Int(n) => Some(*n),
            _ => None,
        }
    }

    fn sync(&self) -> DataMapSync {
        DataMapSync::Optional
    }
}

pub struct SecretMap;

impl DataMap for SecretMap {
    type Entry = ItemKey;
    type Value = i32;

    fn id(&self) -> &str {
        "chemlib:secret"
    }

    fn decode(&self, value: &Tag) -> Option<i32> {
        match value {
            Tag::Int(n) => Some(*n),
            _ => None,
        }
    }
}

struct HasGas;

impl LoadCondition for HasGas {
    fn test(&self, args: &mod_api::serde_json::Value) -> Result<bool, ConditionError> {
        let gas = args
            .get("gas")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ConditionError::new("expected string field `gas`"))?;
        Ok(gas == "boiler:steam")
    }
}

#[derive(Default)]
struct ChemLib;

#[mod_api::sunrise_mod]
impl Hooks for ChemLib {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        r.declare_registry(GASES, RegistryOptions::new().sync(true));
        let oxygen = r.register_entry(
            GASES,
            "chemlib:oxygen",
            Gas {
                color: 0xAA_DD_FF,
                toxic: false,
            },
        );
        let _ = OXYGEN.set(oxygen);
        r.register_data_map(FuelMap);
        r.register_data_map(GasHeatMap);
        r.register_data_map(SecretMap);
        r.register_load_condition("chemlib:has_gas", HasGas);
    }
}
"#;

const BOILER_SOURCE: &str = r##"
use mod_api::{
    DataMapsUpdateCause, DataMapsUpdatedEvent, Hooks, Identifier, Registrar, RegistrationContext,
    ReloadContext, ServerHost, ServerStartedEvent, ServerTickEvent, ServerTickPhase,
};
use std::{
    fs,
    path::Path,
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering},
    },
};

static STEAM: OnceLock<mod_api::EntryKey<chemlib::Gas>> = OnceLock::new();
static RELOAD_COUNT: AtomicUsize = AtomicUsize::new(0);
static RELOAD_LAST_STEAM: AtomicI32 = AtomicI32::new(0);
static INITIAL_OK: AtomicBool = AtomicBool::new(false);
static TICK_DONE: AtomicBool = AtomicBool::new(false);

fn write_pack_file(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

#[derive(Default)]
struct Boiler;

#[mod_api::sunrise_mod]
impl Hooks for Boiler {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let steam = r.register_entry(
            chemlib::GASES,
            "boiler:steam",
            chemlib::Gas {
                color: 0xEE_EE_EE,
                toxic: false,
            },
        );
        let _ = STEAM.set(steam);
    }

    fn data_maps_updated(
        &self,
        context: &dyn ReloadContext,
        event: &mut DataMapsUpdatedEvent<'_>,
    ) {
        if event.registry == "chemlib:gas" && event.cause == DataMapsUpdateCause::ServerReload {
            let steam_key = *STEAM.get().expect("boiler:steam registered");
            if let Ok(Some(heat)) = context.data_map(&steam_key, &chemlib::GasHeatMap) {
                RELOAD_LAST_STEAM.store(heat, Ordering::SeqCst);
                RELOAD_COUNT.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    fn server_started(&self, host: &mut dyn ServerHost, _: &mut ServerStartedEvent) {
        let coal_key = host
            .item_key(&Identifier::parse("minecraft:coal").unwrap())
            .expect("minecraft:coal key");
        let stick_key = host
            .item_key(&Identifier::parse("minecraft:stick").unwrap())
            .expect("minecraft:stick key");
        let steam_key = *STEAM.get().expect("boiler:steam registered");
        let oxygen_key = chemlib::oxygen_key();

        let item_ok = coal_key.data(host, &chemlib::FuelMap) == Ok(Some(vec![200, 300]))
            && stick_key.data(host, &chemlib::FuelMap) == Ok(None);
        let secret_ok = coal_key.data(host, &chemlib::SecretMap) == Ok(Some(999));
        let gas_ok = steam_key.data(host, &chemlib::GasHeatMap) == Ok(Some(373));
        let cond_ok = oxygen_key.data(host, &chemlib::GasHeatMap) == Ok(None);
        let first_open_ok =
            RELOAD_COUNT.load(Ordering::SeqCst) == 1 && RELOAD_LAST_STEAM.load(Ordering::SeqCst) == 373;

        INITIAL_OK.store(
            item_ok && secret_ok && gas_ok && cond_ok && first_open_ok,
            Ordering::SeqCst,
        );
    }

    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut ServerTickEvent<'_>) {
        if !matches!(event.phase, ServerTickPhase::ServerTickStart { .. }) {
            return;
        }
        if TICK_DONE.swap(true, Ordering::SeqCst) {
            return;
        }
        let world = std::env::current_dir().unwrap().join("world");
        let pack = world.join("datapacks/reload_override");
        write_pack_file(
            &pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"m2m reload override","min_format":94,"max_format":94}}"#,
        );
        write_pack_file(
            &pack.join("data/chemlib/data_maps/chemlib/gas/gas_heat.json"),
            r#"{"values":{"boiler:steam":450}}"#,
        );
        write_pack_file(
            &pack.join("data/chemlib/data_maps/item/fuel.json"),
            r#"{"replace":true,"values":{"minecraft:coal":[900]}}"#,
        );
        write_pack_file(
            &world.join("datapacks.json"),
            r#"{"enabled":["vanilla","file/reload_override"],"disabled":[]}"#,
        );

        let reload_cmd_ok = host.commands().run_command("reload");

        let coal_key = host
            .item_key(&Identifier::parse("minecraft:coal").unwrap())
            .expect("minecraft:coal key");
        let steam_key = *STEAM.get().expect("boiler:steam registered");
        let initial_ok = INITIAL_OK.load(Ordering::SeqCst);
        let reload_gas_ok = steam_key.data(host, &chemlib::GasHeatMap) == Ok(Some(450));
        let reload_item_ok = coal_key.data(host, &chemlib::FuelMap) == Ok(Some(vec![900]));
        let reload_event_ok =
            RELOAD_COUNT.load(Ordering::SeqCst) == 2 && RELOAD_LAST_STEAM.load(Ordering::SeqCst) == 450;

        println!(
            "m2m_data_maps initial_ok={initial_ok} reload_cmd_ok={reload_cmd_ok} reload_gas_ok={reload_gas_ok} reload_item_ok={reload_item_ok} reload_event_ok={reload_event_ok}"
        );
        std::process::exit(0);
    }
}
"##;

#[test]
#[ignore = "daily"]
fn two_separately_built_mods_share_data_maps_mergers_and_load_conditions() {
    let profile = server_profile();
    let target = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::create_dir_all(target).unwrap();
    let scratch = tempfile::tempdir_in(target).unwrap();
    let root = scratch.path().canonicalize().unwrap();

    let stub_resources = root.join("stub-resources");
    fs::create_dir(&stub_resources).unwrap();
    for (name, json) in [
        (
            "sunrise-resources.json",
            r#"{"schema":7,"minecraft":"26.3"}"#,
        ),
        ("sunrise-prepare.json", r#"{"output_version":9}"#),
        ("registries.json", "{}"),
    ] {
        fs::write(stub_resources.join(name), json).unwrap();
    }

    let tool = |dir: &Path, args: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_cargo-sunrise-mod"));
        cmd.current_dir(dir)
            .env("SUNRISE_MOD_CACHE", root.join("cache"))
            .env("SUNRISE_HOME", root.join("home"))
            .env("SUNRISE_LAUNCHER_HOME", root.join("launcher"))
            .env("SUNRISE_LAUNCHER_NO_SELF_UPDATE", "1")
            .env("SUNRISE_NO_AUDIO", "1")
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("NO_PROXY", "127.0.0.1")
            .env("no_proxy", "127.0.0.1")
            .args(args);
        passed(cmd.output().unwrap())
    };

    // 1. chemlib library mod (version 1.0.0) with base data_maps/item/fuel.json.
    tool(&root, &["new", "chemlib", "--template", "native"]);
    let chemlib = root.join("chemlib");
    fs::write(chemlib.join("src/lib.rs"), CHEMLIB_SOURCE).unwrap();
    let chemlib_manifest = fs::read_to_string(chemlib.join("sunrise-mod.toml"))
        .unwrap()
        .replace("0.1.0", "1.0.0");
    fs::write(chemlib.join("sunrise-mod.toml"), chemlib_manifest).unwrap();
    write_file(
        &chemlib.join("data/chemlib/data_maps/item/fuel.json"),
        r#"{"values":{"minecraft:coal":[100,200],"minecraft:stick":[50]}}"#,
    );
    write_file(
        &chemlib.join("data/chemlib/data_maps/item/secret.json"),
        r#"{"values":{"minecraft:coal":999}}"#,
    );
    let chemlib_smod = root.join("chemlib.smod");
    fs::write(&chemlib_smod, Package::pack_directory(&chemlib).unwrap()).unwrap();

    // 2. boiler dependent mod merging & partially removing fuel.json and attaching gas_heat.json.
    tool(&root, &["new", "boiler", "--template", "native"]);
    let boiler = root.join("boiler");
    fs::write(boiler.join("src/lib.rs"), BOILER_SOURCE).unwrap();
    let boiler_manifest = fs::read_to_string(boiler.join("sunrise-mod.toml")).unwrap();
    fs::write(
        boiler.join("sunrise-mod.toml"),
        format!("{boiler_manifest}\n[dependencies]\nchemlib = \"^1\"\n"),
    )
    .unwrap();
    write_file(
        &boiler.join("data/chemlib/data_maps/item/fuel.json"),
        r#"{"values":{"minecraft:coal":[300]},"remove":{"minecraft:coal":100,"minecraft:stick":50}}"#,
    );
    write_file(
        &boiler.join("data/chemlib/data_maps/chemlib/gas/gas_heat.json"),
        r#"{"values":{"boiler:steam":{"neoforge:conditions":[{"type":"chemlib:has_gas","gas":"boiler:steam"}],"value":373},"chemlib:oxygen":{"neoforge:conditions":[{"type":"chemlib:has_gas","gas":"other:absent"}],"value":90}}}"#,
    );

    let run = boiler.join("target/sunrise-mod/run");
    let _ = fs::remove_dir_all(&run);
    fs::create_dir_all(run.join("game")).unwrap();
    fs::write(run.join("game/eula.txt"), "eula=true\n").unwrap();
    let stdout = tool(
        &boiler,
        &[
            "run",
            "--with",
            chemlib_smod.to_str().unwrap(),
            "--resources",
            stub_resources.to_str().unwrap(),
            "--",
            "--dedicated",
            "--initSettings",
        ],
    );
    let executable = stdout
        .lines()
        .find_map(|line| line.strip_prefix("Starting "))
        .and_then(|line| line.split(" with ").next())
        .map(PathBuf::from)
        .expect("run names the program it starts");
    let prog = executable
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let out = run_game(&root, "both", &profile, &run.join("app"), &prog);
    let line = out
        .lines()
        .find(|l| l.starts_with("m2m_data_maps "))
        .unwrap_or_else(|| panic!("missing marker in output:\n{out}"));
    assert_eq!(
        line,
        "m2m_data_maps initial_ok=true reload_cmd_ok=true reload_gas_ok=true reload_item_ok=true reload_event_ok=true",
        "two-mod data maps test failed: {line}"
    );
}
