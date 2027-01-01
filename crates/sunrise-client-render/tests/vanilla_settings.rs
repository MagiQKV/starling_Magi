//! Without `sunrise-extras` the Extras' files don't apply and stay byte for byte; with it they apply (docs/forking.md).
use std::{fs, path::Path};

use sunrise_client_render::{
    extras::{self, Extras},
    graphics::{self, Graphics, GraphicsApi, HdrMode},
    mod_list::{self, ModList},
    settings::Settings,
};

/// Every line of the Extras file with a value other than its default.
fn every_extra_changed() -> String {
    Extras::default()
        .serialize()
        .lines()
        .map(|line| {
            let (key, value) = line.split_once(':').expect("key:value");
            let value = match value {
                "true" => "false".to_owned(),
                "false" => "true".to_owned(),
                v if v.starts_with("key.keyboard.") => "key.keyboard.j".to_owned(),
                _ if key == "musicOff" => "minecraft:music.menu".to_owned(),
                _ if key == "lastShaderPack" => "pack.zip".to_owned(),
                v => v
                    .parse::<u32>()
                    .map_or(v.to_owned(), |n| (n + 1).to_string()),
            };
            format!("{key}:{value}\n")
        })
        .collect()
}

/// Graphics changed from every default it can, with a shader pack picked.
fn every_graphic_changed() -> Graphics {
    let mut g = Graphics::default();
    g.cave_culling = !g.cave_culling;
    g.opaque_ice = !g.opaque_ice;
    g.cache_signs = !g.cache_signs;
    g.chunk_updates = 5;
    g.sky = !g.sky;
    g.fog = !g.fog;
    g.fxaa = !g.fxaa;
    g.taa = !g.taa;
    g.resolution_scale = 50;
    g.hdr_lighting = !g.hdr_lighting;
    g.hdr = HdrMode::On;
    g.translucent_batching = !g.translucent_batching;
    g.api = GraphicsApi::Dx12;
    g.shader_pack = "pack.zip".to_owned();
    g
}

/// A game folder with every Sunrise settings file written; their names and bytes.
fn game_folder(dir: &Path) -> Vec<(&'static str, Vec<u8>)> {
    // This game's data version: an older one has vanilla's fixers reset the backend to default.
    fs::write(
        dir.join("options.txt"),
        format!(
            "version:{}\nfov:0.25\npreferredGraphicsBackend:\"vulkan\"\n",
            sunrise_world::DATA_VERSION
        ),
    )
    .unwrap();
    fs::write(dir.join(extras::FILE), every_extra_changed()).unwrap();
    fs::write(
        dir.join(graphics::FILE),
        every_graphic_changed().serialize(),
    )
    .unwrap();
    let mods = ModList {
        enabled: ["examplemod".to_owned()].into(),
        keys: [(
            "examplemod".to_owned(),
            [("zoom".to_owned(), "key.keyboard.z".to_owned())].into(),
        )]
        .into(),
        ..ModList::default()
    };
    mods.save(dir).unwrap();
    [extras::FILE, graphics::FILE, mod_list::FILE]
        .into_iter()
        .map(|name| {
            (
                name,
                fs::read(dir.join(name)).unwrap_or_else(|e| panic!("{name}: {e}")),
            )
        })
        .collect()
}

#[cfg(not(feature = "sunrise-extras"))]
fn unchanged(dir: &Path, files: &[(&str, Vec<u8>)], when: &str) {
    for (name, bytes) in files {
        assert_eq!(
            &fs::read(dir.join(name)).unwrap(),
            bytes,
            "{name} changed {when}"
        );
    }
}

#[cfg(not(feature = "sunrise-extras"))]
#[test]
fn a_vanilla_build_applies_no_sunrise_setting_and_keeps_their_files() {
    assert!(!sunrise_client_render::options_ui::sunrise_extras());
    let dir = tempfile::tempdir().unwrap();
    let files = game_folder(dir.path());
    let options = dir.path().join("options.txt");
    let mut settings = Settings::load(&options);
    // No AI and Agent Control are agent control's, which every build has; nothing else is read.
    let mut expected = Extras::vanilla();
    expected.no_ai = true;
    expected.agent_control = true;
    assert_eq!(
        settings.extras, expected,
        "an Extras key took effect, or an agent setting was not read"
    );
    assert!(!settings.extras.dynamic_lights && !settings.extras.hide_block_particles);
    assert_eq!(
        settings.extras.shader_pack_key, "key.keyboard.unknown",
        "the K toggle is bound"
    );
    // The mod list is the mod platform's, not an extra: a vanilla + mods build reads it.
    assert!(
        settings.mods.enabled.contains("examplemod"),
        "the mod list was not read: {:?}",
        settings.mods.enabled
    );
    assert_eq!(settings.mods.keys["examplemod"]["zoom"], "key.keyboard.z");
    assert_eq!(settings.fov, 80.0, "options.txt is still read");
    unchanged(dir.path(), &files, "by loading");
    // A mod key the player rebinds is saved; the Extras' and the graphics files stay as they are.
    settings
        .mods
        .keys
        .get_mut("examplemod")
        .unwrap()
        .insert("zoom".to_owned(), "key.keyboard.x".to_owned());
    settings.save(&options);
    settings.sunrise.save(dir.path());
    let (gated, mod_list) = files.split_at(2);
    assert_eq!(mod_list[0].0, mod_list::FILE);
    unchanged(dir.path(), gated, "by saving");
    let saved = ModList::load(dir.path());
    assert!(saved.enabled.contains("examplemod"));
    assert_eq!(
        saved.keys["examplemod"]["zoom"], "key.keyboard.x",
        "a mod key was not saved"
    );
}

#[cfg(feature = "sunrise-extras")]
#[test]
fn an_extras_build_applies_both_files() {
    assert!(sunrise_client_render::options_ui::sunrise_extras());
    let dir = tempfile::tempdir().unwrap();
    game_folder(dir.path());
    let settings = Settings::load(&dir.path().join("options.txt"));
    let e = &settings.extras;
    assert!(e.dynamic_lights && e.hide_block_particles && e.pregen && e.own_name_tag);
    assert_eq!(e.shader_pack_key, "key.keyboard.j");
    assert_eq!(e.music_off, ["minecraft:music.menu"]);
    assert_eq!(*e, Extras::parse(&every_extra_changed()));
    assert!(settings.mods.enabled.contains("examplemod"));
    // Starling keeps the graphics screen built in: the saved graphics always apply, with no mod to ask.
    let g = &settings.sunrise;
    let changed = every_graphic_changed();
    assert_eq!(
        (g.taa, g.fxaa, g.sky, g.fog, g.chunk_updates),
        (changed.taa, changed.fxaa, changed.sky, changed.fog, 5)
    );
    assert_eq!(
        (g.api, g.shader_pack.as_str()),
        (GraphicsApi::Dx12, "pack.zip")
    );
    assert_eq!(g.hdr, HdrMode::On, "HDR Output did not apply");
}
