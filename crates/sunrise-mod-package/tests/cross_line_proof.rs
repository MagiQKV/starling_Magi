//! The cross-line proof fixture read by the game's line-aware loader, as a folder and as a `.smod`; no SDK, no build.
use std::{
    fs,
    path::{Path, PathBuf},
};
use sunrise_core::version::VERSION_ID;
use sunrise_mod_package::{Content, Manifest, Package, manifest::game_line};

/// A 40-hex SDK commit: any, for a package that is read and not built.
const PIN: &str = "0123456789abcdef0123456789abcdef01234567";

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/fixtures/cross-line-proof")
}

/// Every file under `dir`, relative, sorted.
fn files(dir: &Path) -> Vec<PathBuf> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.push(path.strip_prefix(root).unwrap().to_owned());
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

/// A line that is not `VERSION_ID`: the next minor of a `major.minor[.patch]` line.
fn other_line() -> String {
    let mut parts = VERSION_ID.split('.');
    let major = parts.next().expect("a major version");
    let minor: u32 = parts
        .next()
        .and_then(|minor| minor.parse().ok())
        .expect("a numeric minor version");
    format!("{major}.{}", minor + 1)
}

/// A copy of the fixture made for `line`: its `[native]` table filled in and the top-level `game` a build writes.
fn made_for(line: &str, into: &Path) -> PathBuf {
    let dir = into.join(format!("made-for-{}", line.replace('.', "_")));
    for file in files(&fixture()) {
        let to = dir.join(&file);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(fixture().join(&file), to).unwrap();
    }
    let manifest = dir.join("sunrise-mod.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    assert!(
        text.contains("game = \"GAME\"") && text.contains("sunrise = \"HEAD\""),
        "the fixture's [native] has lost its placeholders:\n{text}"
    );
    let text = text
        .replace("game = \"GAME\"", &format!("game = \"{line}\""))
        .replace("sunrise = \"HEAD\"", &format!("sunrise = \"{PIN}\""));
    fs::write(manifest, format!("game = \"{line}\"\n{text}")).unwrap();
    dir
}

/// `dir` packed as the `.smod` beside it.
fn packed(dir: &Path) -> PathBuf {
    let smod = dir.with_extension("smod");
    fs::write(&smod, Package::pack_directory(dir).unwrap()).unwrap();
    smod
}

#[test]
fn other_line_is_another_line() {
    let other = other_line();
    assert_ne!(other, VERSION_ID);
    assert!(game_line(&other));
}

#[test]
fn the_fixture_names_no_game_line_of_its_own() {
    // One tree builds the fixture for every line: a line written into it would be the line it is
    // proven on, and the proof would pass on that line alone.
    for file in files(&fixture()) {
        let text = fs::read_to_string(fixture().join(&file)).unwrap();
        assert!(
            !text.contains(VERSION_ID),
            "{} names the game line {VERSION_ID}: the tests fill the line in, the fixture does not know it",
            file.display()
        );
    }
}

#[test]
fn the_fixture_loads_on_the_line_the_game_implements() {
    let scratch = tempfile::tempdir().unwrap();
    let dir = made_for(VERSION_ID, scratch.path());
    for path in [dir.clone(), packed(&dir)] {
        let package = Package::read_for_game(&path).unwrap_or_else(|e| panic!("{e}"));
        let manifest = &package.manifest;
        assert_eq!(manifest.id, "cross_line_proof");
        assert_eq!(manifest.game.as_deref(), Some(VERSION_ID));
        let native = manifest
            .native
            .as_ref()
            .expect("the fixture is a native mod");
        assert_eq!(native.game, VERSION_ID);
        assert_eq!(native.sunrise, PIN);

        let content = Content::read(&path, manifest).unwrap_or_else(|e| panic!("{e}"));
        // The native part ticks this block: it is the content's, so the game has it when `register` asks.
        assert!(
            content
                .blocks
                .iter()
                .any(|block| block.id == "cross_line_proof:ticker"),
            "{:?}",
            content.blocks.iter().map(|b| &b.id).collect::<Vec<_>>()
        );
        assert!(
            content
                .items
                .iter()
                .any(|item| item.id == "cross_line_proof:token"),
            "{:?}",
            content.items.iter().map(|i| &i.id).collect::<Vec<_>>()
        );
        assert!(
            content
                .files
                .iter()
                .any(|file| file == "data/cross_line_proof/recipe/token.json"),
            "{:?}",
            content.files
        );
    }
}

#[test]
fn the_fixture_made_for_one_line_is_refused_on_another_naming_both() {
    let scratch = tempfile::tempdir().unwrap();
    let other = other_line();
    for (declared, running) in [(other.as_str(), VERSION_ID), (VERSION_ID, other.as_str())] {
        let dir = made_for(declared, scratch.path());
        let refusal = format!("this mod is for game {declared}, but the running game is {running}");
        for path in [dir.clone(), packed(&dir)] {
            let error = Package::read_for_line(&path, running)
                .err()
                .expect("a package for another line must be refused");
            assert!(error.contains(&refusal), "{error}");
            let package = Package::read_for_line(&path, declared).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(package.manifest.game.as_deref(), Some(declared));
        }
    }
}

#[test]
fn a_manifest_of_two_lines_is_refused_naming_both() {
    let scratch = tempfile::tempdir().unwrap();
    let dir = made_for(VERSION_ID, scratch.path());
    let other = other_line();
    let text = fs::read_to_string(dir.join("sunrise-mod.toml"))
        .unwrap()
        .replacen(
            &format!("game = \"{VERSION_ID}\""),
            &format!("game = \"{other}\""),
            1,
        );
    let error = Manifest::parse(&text).expect_err("two lines in one manifest");
    assert!(
        error.contains("disagrees")
            && error.contains(&format!("{other:?}"))
            && error.contains(&format!("{VERSION_ID:?}")),
        "{error}"
    );
}
