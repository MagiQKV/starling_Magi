use std::{fs, path::Path, process::Command};
use sunrise_mod_api_gen::{functions, patch, staging};

const MARKER: &str = "#[sunrise_mod_api_macros::replaceable]";
const FIRST: &str = "lower::implementation::<Counter as Increment>::step";
const SECOND: &str = "lower::implementation::<Counter as Decrement>::step";

fn fixture(root: &Path) {
    for (path, text) in [
        (
            "crates/sunrise-client/Cargo.toml",
            "[package]\nname = 'sunrise-client'\n[dependencies]\n[features]\nclient = []\n",
        ),
        ("crates/sunrise-client/src/lib.rs", "mod game; mod entry;"),
        ("crates/sunrise-client/src/game.rs", ""),
        ("crates/sunrise-client/src/entry.rs", ""),
        ("crates/sunrise-mod-api-gen/internals.txt", ""),
        ("crates/sunrise-mod-api-gen/source-layout", "split"),
        ("crates/sunrise-mod-api-gen/crossing-foreign.json", "[]"),
        (
            "Cargo.lock",
            "version = 4\n\n[[package]]\nname = \"lower\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"sunrise-client\"\nversion = \"0.1.0\"\n",
        ),
        (
            "crates/lower/Cargo.toml",
            "[package]\nname = 'lower'\nversion = '0.1.0'",
        ),
        (
            "crates/lower/src/lib.rs",
            "mod contracts; mod owner; mod implementation; mod untouched;",
        ),
        (
            "crates/lower/src/contracts.rs",
            r#"
pub(crate) trait Increment {
    fn step(&mut self, by: i32) -> i32;
    fn offset(&self) -> i32 { 1 }
}
pub(crate) trait Decrement { fn step(&mut self, by: i32) -> i32; }
"#,
        ),
        (
            "crates/lower/src/owner.rs",
            "pub(crate) struct Counter { pub(super) value: i32 }
struct Unrelated;",
        ),
        ("crates/lower/src/untouched.rs", "fn private() {}"),
        (
            "crates/lower/src/implementation.rs",
            r#"
use crate::contracts::{Decrement, Increment};
use crate::owner::Counter;

fn helper(value: i32) -> i32 { value * 2 }
impl Increment for Counter {
    #[sunrise_mod_api_macros::replaceable]
    fn step(&mut self, by: i32) -> i32 {
        self.value += helper(by) + <Self as Increment>::offset(self);
        self.value
    }
}
impl Decrement for Counter {
    #[sunrise_mod_api_macros::replaceable]
    fn step(&mut self, by: i32) -> i32 {
        self.value -= by;
        self.value
    }
}
impl Counter {
    fn step(&mut self, by: i32) -> i32 { self.value + by + 100 }
}

pub fn values() -> [i32; 3] {
    let mut counter = Counter { value: 0 };
    [Increment::step(&mut counter, 3), Decrement::step(&mut counter, 2), counter.step(1)]
}
"#,
        ),
    ] {
        let file = root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
    for package in [
        "sunrise-gameplay-common",
        "sunrise-gameplay",
        "sunrise-client-gameplay",
    ] {
        let crate_dir = root.join("crates").join(package);
        fs::create_dir_all(crate_dir.join("src")).unwrap();
        fs::write(
            crate_dir.join("Cargo.toml"),
            format!("[package]\nname = '{package}'\n"),
        )
        .unwrap();
        fs::write(crate_dir.join("src/lib.rs"), "pub mod game;").unwrap();
        fs::write(crate_dir.join("src/game.rs"), "").unwrap();
    }
}

fn stage(root: &Path) -> Result<staging::Staged, String> {
    staging::stage(
        root,
        &root.join("internals.json"),
        staging::Mode::Build,
        &staging::Build {
            commit: "fixture".into(),
        },
    )
}

#[test]
#[ignore = "daily"]
fn marked_lower_trait_methods_copy_and_run_in_separate_slots() {
    let scratch = tempfile::tempdir().unwrap();
    let out = scratch.path();
    let pristine = out.join("pristine");
    let staged = out.join("staged");
    fixture(&pristine);
    fixture(&staged);
    let result = stage(&staged).unwrap();
    let data = fs::read_to_string(staged.join(functions::FILE)).unwrap();
    let (_, index): (_, functions::FunctionIndex) =
        mod_surface::build_data::read(functions::FILE, &data).unwrap();
    let index = index.checked().unwrap();
    for target in [FIRST, SECOND] {
        assert!(result.replace.slots.contains(target));
        assert!(index.functions.contains_key(target));
    }
    assert_ne!(
        index.trait_slots[FIRST].cell,
        index.trait_slots[SECOND].cell
    );
    assert!(!index.functions.contains_key("lower::owner::Counter::step"));
    let patches = patch::generate(
        &pristine,
        "fixture_patch",
        &[FIRST.into(), SECOND.into()],
        &Default::default(),
        &index,
    )
    .unwrap();
    let [(patch_name, patch_source)] = patches.libs.as_slice() else {
        panic!("expected one lower-crate patch library");
    };
    assert!(!patch_source.contains("untouched"));
    let owner = fs::read_to_string(staged.join("crates/lower/src/owner.rs")).unwrap();
    assert!(owner.lines().any(|line| line == "struct Unrelated;"));
    let implementation = staged.join("crates/lower/src/implementation.rs");
    // rustc alone has no attribute crate. Strip just the no-op source marker.
    let source = fs::read_to_string(&implementation).unwrap();
    fs::write(implementation, source.replace(MARKER, "")).unwrap();

    let compile = |name: &str, source: &Path, dependencies: &[&str], library: bool| {
        let binary = if library {
            out.join(format!("lib{name}.rlib"))
        } else {
            out.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
        };
        let mut rustc = Command::new("rustc");
        rustc
            .args(["--edition=2024", "--crate-name", name, "-L"])
            .arg(format!("dependency={}", out.display()))
            .arg(source)
            .arg("-o")
            .arg(&binary);
        if library {
            rustc.arg("--crate-type=rlib");
        }
        for dependency in dependencies {
            rustc.arg("--extern").arg(format!(
                "{dependency}={}",
                out.join(format!("lib{dependency}.rlib")).display()
            ));
        }
        let output = rustc.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        binary
    };
    compile("lower", &staged.join("crates/lower/src/lib.rs"), &[], true);
    let patch_file = out.join("patch.rs");
    // Wrap the copies at their generated entry points so the two slots have observable effects.
    let extra = r#"
pub fn increment(counter: &mut lower::owner::Counter, by: i32) -> i32 {
    use implementation::__Fnr_Counter_as_Increment_step as _;
    counter.__fnr_step(by) + 10
}
pub fn decrement(counter: &mut lower::owner::Counter, by: i32) -> i32 {
    use implementation::__Fnr_Counter_as_Decrement_step as _;
    counter.__fnr_step(by) - 5
}
"#;
    let increment_slot = &index.trait_slots[FIRST].installer;
    let decrement_slot = &index.trait_slots[SECOND].installer;
    fs::write(&patch_file, format!(
        "{patch_source}\n{extra}\n         pub fn install_increment() -> bool {{ lower::owner::Counter::{increment_slot}(increment) }}\n         pub fn install_decrement() -> bool {{ lower::owner::Counter::{decrement_slot}(decrement) }}"
    )).unwrap();
    compile(patch_name, &patch_file, &["lower"], true);
    let runner = out.join("runner.rs");
    fs::write(
        &runner,
        format!(
            r#"
fn main() {{
    assert_eq!(lower::implementation::values(), [7, 5, 106]);
    assert!({patch_name}::install_increment());
    assert_eq!(lower::implementation::values(), [17, 5, 106]);
    assert!({patch_name}::install_decrement());
    assert_eq!(lower::implementation::values(), [17, 0, 106]);
}}
"#
        ),
    )
    .unwrap();
    let binary = compile("runner", &runner, &["lower", patch_name], false);
    assert!(Command::new(binary).status().unwrap().success());
}

#[test]
fn staging_rejects_a_duplicate_marked_trait_target() {
    let scratch = tempfile::tempdir().unwrap();
    fixture(scratch.path());
    let implementation = scratch.path().join("crates/lower/src/implementation.rs");
    let initial = fs::read_to_string(&implementation).unwrap();
    fs::write(
        implementation,
        format!(
            r#"{initial}
mod other {{ pub trait Increment {{ fn step(&mut self, by: i32) -> i32; }} }}
impl other::Increment for Counter {{ fn step(&mut self, by: i32) -> i32 {{ by }} }}
"#
        ),
    )
    .unwrap();
    let error = stage(scratch.path()).err().unwrap();
    assert_eq!(
        error,
        format!("ambiguous marked replacement target `{FIRST}`")
    );
}
