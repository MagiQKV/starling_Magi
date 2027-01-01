//! Starling's part of native_shaders.rs: Sunrise's own shader packs (docs/shaders.md), which Sunrise
//! no longer runs and Starling does. The pick in `shaderpacks/` (a folder with
//! `sunrise-shaders.toml`, or a `.sshader`; `game/interface/shader_packs.rs`) runs once it passes
//! `sunrise_shader_api::check`. The pack is looked at twice a second: a saved file (or saved option
//! values) is checked and the pack rebuilt, and a pack that fails is refused with its problems in
//! the chat while the last good one keeps drawing. Out of Sunrise's file, so a sync with Sunrise
//! meets only the `mod` line.
#![allow(clippy::wildcard_imports)]

#[allow(unused_imports)]
use super::*;
use std::time::{Duration, Instant};
use sunrise_game_data::text::Text;
use sunrise_shader_api::{Api, Manifest, Pack, Primaries, check};

pub(in crate::game) const LOOK_EVERY: Duration = Duration::from_millis(500);
const RED: u32 = 0xFF5555;

/// Where the pick of one of Sunrise's own packs was found, and when its files were last read.
#[derive(Default)]
pub(in crate::game) struct Look {
    /// The pack's files when it was last read (`fingerprint`).
    stamp: Option<u64>,
    looked: Option<Instant>,
    selection: String,
    resolved: PathBuf,
    pub(in crate::game) resolved_at: Option<Instant>,
    /// Whether the resolved path is one of Sunrise's own packs, as last looked at.
    pub(in crate::game) native: bool,
    /// One of Sunrise's own packs is the pick that runs (`advance_shader_pack`).
    pub(in crate::game) runs: bool,
}

impl Look {
    /// The files are read again, whatever they were: the renderer or the resources changed.
    pub(in crate::game) fn again(&mut self) {
        self.stamp = None;
        self.looked = None;
    }
}

/// The player's option values of the pack at `path`, when there are any, in its fingerprint.
pub(in crate::game) fn hash_values(path: &Path, hasher: &mut std::hash::DefaultHasher) {
    fn walk(path: &Path, hasher: &mut std::hash::DefaultHasher) -> Option<()> {
        let meta = std::fs::metadata(path).ok()?;
        path.hash(hasher);
        if meta.is_dir() {
            let mut entries: Vec<_> = std::fs::read_dir(path)
                .ok()?
                .flatten()
                .map(|e| e.path())
                .collect();
            entries.sort();
            for entry in entries {
                walk(&entry, hasher)?;
            }
        } else {
            meta.len().hash(hasher);
            meta.modified().ok()?.hash(hasher);
        }
        Some(())
    }
    if let Ok(manifest) = Pack::read_manifest(path) {
        let values_pack = sunrise_client::shader_pack_list::native_values_pack(path, &manifest.id);
        let values = sunrise_client::shader_pack_list::values_path(&values_pack);
        let _ = walk(&values, hasher);
    }
}

impl NativeShaders {
    /// The path the pick `picked` runs from: a `sunrise:<id>` pick found by its manifest's id
    /// (`shader_pack_list::resolve`), looked for again twice a second; `filesystem` (the developer
    /// override) takes the name as a path.
    pub fn resolve_path(&mut self, dir: &Path, picked: &str, filesystem: bool) -> PathBuf {
        let look = &mut self.look;
        if look.selection != picked || look.resolved_at.is_none_or(|t| t.elapsed() >= LOOK_EVERY) {
            let resolved = if filesystem {
                dir.join(picked)
            } else {
                sunrise_client::shader_pack_list::resolve(dir, picked).1
            };
            // A manifest being edited may be temporarily invalid. Keep its path so the
            // reload reports the error and retains the last good shader.
            let unresolved =
                !filesystem && picked.starts_with("sunrise:") && resolved == dir.join(picked);
            let keep_path = unresolved
                && look.selection == picked
                && look.resolved_at.is_some()
                && Pack::read_manifest(&look.resolved).is_err();
            if !keep_path {
                look.resolved = resolved;
            }
            look.native = sunrise_shader_api::package::is_pack(&look.resolved);
            look.selection = picked.to_owned();
            look.resolved_at = Some(Instant::now());
        }
        look.resolved.clone()
    }

    /// Where the pick `picked` is when it is one of Sunrise's own packs, else `None`. Another
    /// pick is looked for on disk once, when it is picked.
    pub fn native_path(&mut self, dir: &Path, picked: &str, filesystem: bool) -> Option<PathBuf> {
        let named = crate::game::client_side::shader_packs::is_native_name(picked);
        if named || self.look.native || self.look.selection != picked {
            self.resolve_path(dir, picked, filesystem);
        }
        (named || self.look.native).then(|| self.look.resolved.clone())
    }

    /// The pick changed to `name` (a resolved path): its files are read again.
    pub fn select(&mut self, name: &str) {
        self.picked = name.to_owned();
        self.look.stamp = None;
        self.look.looked = None;
    }

    pub fn picking(name: &str) -> Self {
        Self {
            picked: name.to_owned(),
            ..Self::default()
        }
    }
}

impl crate::game::ClientGame<'_> {
    /// Builds the pack at `path` when its files changed since it was last read, its outcome kept
    /// under the pick's Iris compatibility switch `mode` (`outcome`), as `pack_shape` reads it.
    pub(in crate::game) fn tick_native_shader_pack(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        path: &Path,
        mode: IrisCompat,
    ) {
        // A reload would replace the pack a `screenshot-sequence` draws: it waits for the reply.
        if self.client.screenshot_sequence.0.is_some() {
            return;
        }
        let now = Instant::now();
        let look = &mut self.client.native_shaders.look;
        if look.looked.is_some_and(|t| now - t < LOOK_EVERY) {
            return;
        }
        look.looked = Some(now);
        let stamp = fingerprint(path);
        if stamp == look.stamp || (linear_frame_switch() && refused(path, stamp, mode)) {
            return;
        }
        let reload = look.stamp.is_some();
        look.stamp = stamp;
        let Some(renderer) = &mut self.client.renderer.0 else {
            return;
        };
        let pack_resources = &self.common.pack;
        let client_pack = &self.client.client_pack;
        let facts = self.common.res.facts();
        let result = Pack::read(path).map_err(|e| vec![e]).and_then(|pack| {
            if let Some(why) = not_drawn(&pack.manifest, linear_frame_switch()) {
                return Err(vec![why]);
            }
            let report = check(&pack)
                .map_err(|p| p.iter().map(ToString::to_string).collect::<Vec<String>>())?;
            // The player's values (the pack's Shader Options page), else the defaults.
            let options = &pack.manifest.options;
            let values_pack =
                sunrise_client::shader_pack_list::native_values_pack(path, &pack.manifest.id);
            let values = sunrise_client::shader_pack_list::load_values(&values_pack, options);
            let constants = options.iter().map(|o| o.id.clone()).zip(values).collect();
            let sprites = || {
                let layers = client_pack.render.sprite_layers.iter();
                layers.map(|(name, layer)| (name.as_str(), *layer))
            };
            let tags = pack.manifest.sprite_tags(sprites());
            let mut materials = pack.manifest.sprite_materials(sprites());
            // `blocks` lists: the sprites their models draw with, where no pattern named them.
            let listed = pack.manifest.material_blocks();
            if !listed.is_empty() {
                let macros = sunrise_shaders::Macros::standard();
                let properties = sunrise_shaders::Properties::parse(&listed, &macros);
                let ids = sunrise_shaders::BlockIds::parse(&properties);
                let table = crate::game::client_side::shader_packs::block_id_table(
                    pack_resources,
                    client_pack,
                    &ids,
                );
                for (layer, id) in table.iter().step_by(2).enumerate() {
                    let layer = layer as u32;
                    if *id > 0 && !materials.iter().any(|m| m.0 == layer) {
                        materials.push((layer, *id as u32));
                    }
                }
                materials.sort_unstable();
            }
            let layers = sprites().map(|(_, l)| l as usize + 1).max().unwrap_or(0);
            let translucent = pack.manifest.translucent_layers(&materials, layers);
            // Each light-giving block state's `[[lights]]` colour, with its level.
            let mut lights = sunrise_client::gfx::block_light::LightTable::default();
            if !pack.manifest.lights.is_empty() {
                for (id, state) in facts.states.iter().enumerate() {
                    if state.emission == 0 {
                        continue;
                    }
                    if let Some(color) = pack.manifest.light_of(&state.name) {
                        lights.insert(id as u32, (color, state.emission));
                    }
                }
            }
            let labels = renderer
                .set_native_shader_pack(Some((report, constants, tags, materials, lights)))
                .map_err(|e| vec![e])?;
            Ok((pack.manifest, labels, translucent))
        });
        remember(path, stamp, mode, result.is_ok());
        // The resources were loaded without a native pack, so without the resource packs'
        // LabPBR maps its material stage reads: load them once, now that one runs.
        if result.as_ref().is_ok_and(|(m, _, _)| m.material.is_some())
            && !sunrise_client::sprites::labpbr_maps()
        {
            sunrise_client::sprites::set_labpbr_maps(true);
            log::info!("Sunrise: reloading resources for the LabPBR maps a native pack reads");
            self.reload_packs(lp);
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        match result {
            Ok((m, labels, translucent)) => {
                self.set_translucent_layers(lp, translucent);
                log::info!(
                    "shader pack {} {}: {} in {} ms",
                    m.id,
                    m.version,
                    labels.join(", "),
                    now.elapsed().as_millis()
                );
                if reload {
                    self.client_system_message(
                        lp,
                        Text::literal(format!("Shader pack {} reloaded", m.name)),
                    );
                }
            }
            Err(problems) => {
                log::warn!("shader pack {name} refused: {}", problems.join("; "));
                self.client_system_message(
                    lp,
                    Text::colored(format!("Shader pack {name} refused:"), RED),
                );
                for p in problems {
                    self.client_system_message(lp, Text::colored(p, RED));
                }
            }
        }
    }
}

/// Why the game doesn't draw a pack the check may still pass: `[frame] primaries = "bt2020"`
/// isn't served yet (#14584), and shader API 0.2 is drawn only under `SUNRISE_HDR_FRAME=float`
/// (`switch`).
pub(in crate::game) fn not_drawn(m: &Manifest, switch: bool) -> Option<String> {
    if m.primaries == Primaries::Bt2020 {
        return Some(
            "[frame] primaries = \"bt2020\" isn't served yet: leave it out, or set \"bt709\""
                .into(),
        );
    }
    if m.entity.is_some() {
        return Some("the [entity] stage isn't drawn yet: leave it out".into());
    }
    (m.api != Api::V0_1 && !switch).then(|| {
        format!(
            "it is written for shader API {}, which is experimental and drawn only under \
             SUNRISE_HDR_FRAME=float: sunrise-shader check takes it, the game takes shader API 0.1",
            m.api
        )
    })
}

#[cfg(test)]
mod tests {
    use super::{NativeShaders, fingerprint, not_drawn};
    use sunrise_shader_api::Manifest;

    fn manifest(api: &str, extra: &str) -> Manifest {
        Manifest::parse(&format!(
            "schema = 1\nid = \"p\"\nname = \"P\"\nversion = \"1\"\napi = \"{api}\"\n\
             [[post]]\nfile = \"post.wgsl\"\n{extra}"
        ))
        .unwrap()
    }

    #[test]
    fn stable_options_are_in_the_reload_signature_and_override_keeps_its_path() {
        let dir =
            std::env::temp_dir().join(format!("sunrise-native-identity-{}", std::process::id()));
        let pack = dir.join("native-test_mod");
        std::fs::create_dir_all(&pack).unwrap();
        std::fs::write(pack.join(sunrise_shader_api::MANIFEST),
            "schema = 1\nid = \"p\"\nname = \"P\"\nversion = \"1\"\napi = \"0.1\"\n[[post]]\nfile = \"post.wgsl\"\n").unwrap();
        std::fs::write(pack.join("post.wgsl"), "fixture").unwrap();
        let mut state = NativeShaders::default();
        assert_eq!(state.resolve_path(&dir, "sunrise:p", false), pack);
        let first = fingerprint(&pack).unwrap();
        let manifest_path = pack.join(sunrise_shader_api::MANIFEST);
        let manifest = std::fs::read_to_string(&manifest_path).unwrap();
        std::fs::write(&manifest_path, "temporarily invalid").unwrap();
        state.look.resolved_at = Some(std::time::Instant::now() - super::LOOK_EVERY);
        assert_eq!(state.resolve_path(&dir, "sunrise:p", false), pack);
        assert_ne!(fingerprint(&pack).unwrap(), first);
        std::fs::write(&manifest_path, manifest).unwrap();
        let first = fingerprint(&pack).unwrap();
        let values = sunrise_client::shader_pack_list::native_values_pack(&pack, "p");
        let path = sunrise_client::shader_pack_list::values_path(&values);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "strength=2\n").unwrap();
        assert_ne!(fingerprint(&pack).unwrap(), first);
        std::fs::rename(&pack, dir.join("renamed")).unwrap();
        state.look.resolved_at = None;
        assert_eq!(
            state.resolve_path(&dir, "sunrise:p", false),
            dir.join("renamed")
        );
        let manifest_path = dir.join("renamed").join(sunrise_shader_api::MANIFEST);
        let text = std::fs::read_to_string(&manifest_path)
            .unwrap()
            .replace("id = \"p\"", "id = \"other\"");
        std::fs::write(manifest_path, text).unwrap();
        state.look.resolved_at = Some(std::time::Instant::now() - super::LOOK_EVERY);
        assert_eq!(
            state.resolve_path(&dir, "sunrise:p", false),
            dir.join("sunrise:p"),
            "a valid different manifest ID must not replace the selected identity"
        );
        let mut override_state = NativeShaders::default();
        assert_eq!(
            override_state.resolve_path(&dir, "native-test_mod", true),
            pack,
            "an explicit missing filesystem override must not switch to another installed pack"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn shader_api_0_2_is_drawn_only_under_the_switch() {
        for switch in [false, true] {
            assert_eq!(not_drawn(&manifest("0.1", ""), switch), None);
            let wide = "[frame]\nblend = \"linear\"\nprimaries = \"bt2020\"\n";
            let why = not_drawn(&manifest("0.2", wide), switch).unwrap();
            assert!(
                why.contains("primaries = \"bt2020\" isn't served yet"),
                "{why}"
            );
            let why = not_drawn(&manifest("0.2", "[entity]\nfile = \"e.wgsl\"\n"), switch);
            assert!(why.unwrap().contains("[entity] stage isn't drawn yet"));
            let named = manifest("0.2", "[frame]\nprimaries = \"bt709\"\n");
            assert_eq!(not_drawn(&named, true), None);
        }
        // Either blend: `"linear"` is drawn as `"gamma"` is.
        for frame in ["", "[frame]\nblend = \"linear\"\n"] {
            let why = not_drawn(&manifest("0.2", frame), false).unwrap();
            assert!(
                why.contains("drawn only under SUNRISE_HDR_FRAME=float"),
                "{why}"
            );
            assert_eq!(not_drawn(&manifest("0.2", frame), true), None, "{frame}");
        }
    }
}
