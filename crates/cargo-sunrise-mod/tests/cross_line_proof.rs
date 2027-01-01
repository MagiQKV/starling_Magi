//! Daily: the cross-line proof fixture runs on the game line of this run's SDK, and its package for another line is refused by name.
#[path = "support/own_sdk.rs"]
mod own_sdk;

use own_sdk::{OwnSdkScratch, copy_dir, passed, record, server_profile, write_file};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use sunrise_mod_package::Package;

const ATTACHED: &str = "cross_line_proof part attached to cross_line_proof:ticker";
const LOADED: &str = "cross_line_proof content item=true recipe=true";
const SERVER_LIMIT: Duration = Duration::from_secs(300);

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/fixtures/cross-line-proof")
}

/// A copy of the fixture at `to` whose `[native]` table names `line` and the SDK commit `sunrise`.
fn made_for(line: &str, sunrise: &str, to: &Path) {
    copy_dir(&fixture(), to);
    let manifest = to.join("sunrise-mod.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    assert!(
        text.contains("game = \"GAME\"") && text.contains("sunrise = \"HEAD\""),
        "the fixture's [native] has lost its placeholders:\n{text}"
    );
    let text = text
        .replace("game = \"GAME\"", &format!("game = \"{line}\""))
        .replace("sunrise = \"HEAD\"", &format!("sunrise = \"{sunrise}\""));
    fs::write(manifest, text).unwrap();
}

/// The next minor of a `major.minor[.patch]` line.
fn other_line(line: &str) -> String {
    let mut parts = line.split('.');
    let major = parts.next().expect("a major version");
    let minor: u32 = parts
        .next()
        .and_then(|minor| minor.parse().ok())
        .expect("a numeric minor version");
    format!("{major}.{}", minor + 1)
}

#[test]
#[ignore = "daily"]
fn a_mod_built_for_the_running_line_runs_and_its_package_for_another_line_is_refused() {
    let resources = server_profile();
    let scratch = OwnSdkScratch::new();
    let root = scratch.root();

    // A starter project pins this run's SDK, so its game line and commit are the fixture's.
    scratch.tool(root, &["new", "pin_probe", "--template", "native"]);
    let pinned = Package::read(&root.join("pin_probe"))
        .unwrap()
        .manifest
        .native
        .expect("a native starter project");
    let project = root.join("cross_line_proof");
    made_for(&pinned.game, &pinned.sunrise, &project);

    // The package the tool writes declares the line it was built for and carries the content.
    scratch.tool(&project, &["build"]);
    let package = project.join("target/sunrise-mod/cross_line_proof.smod");
    let built = Package::read_for_line(&package, &pinned.game).unwrap();
    assert_eq!(built.manifest.game.as_deref(), Some(pinned.game.as_str()));
    assert_eq!(built.manifest.native.as_ref().unwrap().game, pinned.game);
    for file in [
        "data/cross_line_proof/sunrise/block/ticker.json",
        "data/cross_line_proof/sunrise/item/token.json",
        "data/cross_line_proof/recipe/token.json",
    ] {
        assert!(
            Package::entry(&package, file, 4096).unwrap().is_some(),
            "{file} is not in the package"
        );
    }
    assert_eq!(
        Package::entry(&package, "native/src/lib.rs", 4096).unwrap(),
        None,
        "the package carries the mod's source"
    );

    // The same mod made for another line: both `game` fields name it, as that line's build writes them.
    let other = other_line(&pinned.game);
    let other_project = root.join("other_line");
    made_for(&other, &pinned.sunrise, &other_project);
    let manifest = other_project.join("sunrise-mod.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    fs::write(&manifest, format!("game = \"{other}\"\n{text}")).unwrap();
    let foreign = root.join("cross_line_proof-other-line.smod");
    fs::write(&foreign, Package::pack_directory(&other_project).unwrap()).unwrap();
    let refusal = format!(
        "this mod is for game {other}, but the running game is {}",
        pinned.game
    );
    let error = Package::read_for_line(&foreign, &pinned.game)
        .err()
        .expect("a package for another line must be refused");
    assert!(error.contains(&refusal), "{error}");

    // On the line it was built for, the game loads both halves.
    let (app, _) = scratch.stage_dedicated_app("line", &project, &[], &["--initSettings"]);
    let rows = record(&app)["libraries"].as_array().unwrap().len();
    assert_eq!(rows, 1, "one library row, the fixture's");
    let game_dir = root.join("game");
    write_file(&game_dir.join("eula.txt"), "eula=true\n");
    let args = ["--nogui", "--port", "0"];
    let stdout = passed(scratch.start_dedicated_within(
        &app,
        &game_dir,
        &resources,
        &[],
        &args,
        SERVER_LIMIT,
    ));
    for marker in [ATTACHED, LOADED] {
        assert!(
            stdout.lines().any(|line| line == marker),
            "expected `{marker}` in the game's output:\n{stdout}"
        );
    }

    // Offered the other line's package before `--dedicated`, the game refuses it by name and both lines.
    let dev_mod = ["--dev-mod", foreign.to_str().unwrap()];
    let offered =
        scratch.start_dedicated_within(&app, &game_dir, &resources, &dev_mod, &args, SERVER_LIMIT);
    let stderr = String::from_utf8_lossy(&offered.stderr).into_owned();
    passed(offered);
    assert!(
        stderr.lines().any(|line| {
            line.contains("cross_line_proof-other-line.smod")
                && line.contains("not loaded")
                && line.contains(&refusal)
        }),
        "no refusal of the other line's package in:\n{stderr}"
    );
}
