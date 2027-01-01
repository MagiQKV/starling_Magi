//! A settings store with a file of its own loads and saves in every build; only the Extras' two shared files are gated.
use std::{fs, sync::Mutex};

use sunrise_client_render::settings::Settings;
use sunrise_hooks::settings::Store;

/// A store that keeps one line in `sunrise-probe.txt`, as a mod or a platform crate keeps its own file.
struct Probe(Mutex<String>);

impl Store for Probe {
    fn file(&self) -> &'static str {
        "sunrise-probe.txt"
    }
    fn owns(&self, key: &str) -> bool {
        key == "level"
    }
    fn load(&self, _: &str, value: &str) {
        *self.0.lock().unwrap() = value.to_owned();
    }
    fn save(&self, line: &mut dyn FnMut(&str, &str)) {
        line("level", &self.0.lock().unwrap());
    }
    fn is_default(&self) -> bool {
        self.0.lock().unwrap().is_empty()
    }
}

static PROBE: Probe = Probe(Mutex::new(String::new()));

#[test]
fn a_store_with_its_own_file_loads_and_saves_in_every_build() {
    sunrise_hooks::settings::register(&PROBE).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let options = dir.path().join("options.txt");
    fs::write(&options, "fov:0.25\n").unwrap();
    fs::write(dir.path().join("sunrise-probe.txt"), "level:3\n").unwrap();
    let settings = Settings::load(&options);
    assert_eq!(
        *PROBE.0.lock().unwrap(),
        "3",
        "the store's own file was not read"
    );
    *PROBE.0.lock().unwrap() = "4".to_owned();
    settings.save(&options);
    let saved = fs::read_to_string(dir.path().join("sunrise-probe.txt")).unwrap();
    assert_eq!(saved, "level:4\n", "the store's own file was not saved");
}
