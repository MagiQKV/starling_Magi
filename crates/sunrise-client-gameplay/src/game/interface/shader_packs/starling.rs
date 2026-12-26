//! Starling's part of shader_packs.rs, out of Sunrise's file (tools/starling/move_out.py): what Starling
//! adds there lives here, so a sync with Sunrise meets only the `mod` line.
#![allow(clippy::wildcard_imports)]

#[allow(unused_imports)]
use super::*;

/// A pack the renderer is making on its own thread (`Renderer::load_shader_pack`): its ids,
/// which entity spans use once it draws.
pub(in crate::game) struct Making {
    pub(super) ids: PackIds,
}

/// What the Auto profile does to a pack on this device. Packs written for a PC spend most of a
/// phone's frame on their pixels, water and shadow map, so it takes one of the pack's own light
/// profiles (Complementary on a Snapdragon 8 Gen 2 at distance 10: 46 ms of GPU on LOW, 28 ms on
/// VERYLOW), limits the shadow and the resolution, and has terrain draw its depth first. Which
/// profile is lightest is read from what the profiles set (`Values::profiles_by_cost`), not from
/// their names, so any pack that has profiles works.
pub(super) struct AutoProfile {
    /// Place among the pack's profiles, lightest first. A strong phone skips the very lightest
    /// when the pack has three or more (a profile that turns everything off looks like none).
    pub(super) rank: usize,
    pub(super) shadow_resolution: f64,
    pub(super) shadow_distance: f64,
}

impl AutoProfile {
    pub(super) fn here() -> Self {
        use sunrise_client::system_stats::Tier;
        match Tier::here().unwrap_or(Tier::High) {
            Tier::High => Self {
                rank: 1,
                shadow_resolution: 1024.0,
                shadow_distance: 64.0,
            },
            Tier::Mid => Self {
                rank: 0,
                shadow_resolution: 1024.0,
                shadow_distance: 64.0,
            },
            Tier::Low => Self {
                rank: 0,
                shadow_resolution: 512.0,
                shadow_distance: 64.0,
            },
        }
    }
}

/// The pack's option values: the chosen `profile` (`LOW`), then what the player chose on the
/// Shader Options page, which Auto's limits leave alone, then `SUNRISE_SHADER_OPTIONS` lists
/// values over it (`shadowDistance=64.0 SHADOW_QUALITY=0 !BLOOM`).
pub(super) fn picked_values(
    properties: &Properties,
    options: &BTreeMap<String, sunrise_shaders::PackOption>,
    name: &str,
    profile: &str,
    chosen: &BTreeMap<String, String>,
) -> sunrise_shaders::Values {
    let mut values = sunrise_shaders::Values::default();
    if profile == AUTO_PROFILE {
        let auto = AutoProfile::here();
        let ranked = sunrise_shaders::Values::profiles_by_cost(properties, options);
        let at = if ranked.len() > 2 { auto.rank } else { 0 };
        match ranked.get(at) {
            Some((found, cost)) => {
                log::info!(
                    "shader pack {name}: Auto picks profile `{found}` (cost {cost:.1}) of {}",
                    ranked
                        .iter()
                        .map(|(n, c)| format!("{n} {c:.1}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                values = sunrise_shaders::Values::profile(properties, found).unwrap_or_default();
            }
            None => log::info!("shader pack {name}: Auto finds no profile to start from"),
        }
        for (option, limit) in [
            ("shadowMapResolution", auto.shadow_resolution),
            ("shadowDistance", auto.shadow_distance),
        ] {
            if !chosen.contains_key(option) {
                values.cap(option, limit);
            }
        }
    } else if !profile.is_empty() {
        match sunrise_shaders::Values::profile(properties, profile) {
            Some(p) => values = p,
            None => log::warn!("shader pack {name}: no profile `{profile}`"),
        }
    }
    for (option, value) in chosen {
        values.set(option, value);
    }
    if let Ok(list) = std::env::var("SUNRISE_SHADER_OPTIONS") {
        values.parse_list(&list);
    }
    if !values.is_empty() {
        log::info!("shader pack {name}: option values {values:?}");
    }
    values
}

/// The programs a pack can't do without, of those its build left out (`notes`, as `PackPost`'s
/// build writes them: "gbuffers_terrain: skipped: ..."): the world's terrain and the passes that
/// make the final image. On OpenGL ES these are what the GPU refuses (the terrain reads its
/// vertices from 6 storage buffers where GLES allows 4; GLSL ES has no `noperspective`), and the
/// pack then drew the rest over a terrain that wasn't its own: black leaves and held items on an
/// Adreno 618 (#português, 01/12), a plain world on an Adreno 740.
pub(super) fn unfit_on_gl(notes: &[String]) -> Option<&'static str> {
    const NEEDED: [&str; 3] = ["gbuffers_terrain", "composite", "final"];
    NEEDED.into_iter().find(|program| {
        let skipped = format!("{program}: skipped");
        notes.iter().any(|n| n.starts_with(&skipped))
    })
}

/// The packs already said, this run, not to run on OpenGL ES: each is said once.
static SAID_UNFIT: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

impl crate::game::ClientGame<'_> {
    /// A pack built on OpenGL ES without a program it can't do without (`unfit_on_gl`) doesn't
    /// run: the world stays as it is without a pack, in this dimension, and the chat says why once.
    /// It stays the picked pack, so it runs again once the game is back on Vulkan (the launcher's
    /// graphics API, or a start the game moved to OpenGL ES on its own). Returns whether it was
    /// held back.
    pub(in crate::game) fn shader_pack_unfit(
        &mut self,
        name: &str,
        dimension: i32,
        notes: &[String],
    ) -> bool {
        let gl = self
            .client
            .renderer
            .0
            .as_ref()
            .is_some_and(|r| r.info.backend == wgpu::Backend::Gl);
        let Some(program) = gl.then(|| unfit_on_gl(notes)).flatten() else {
            return false;
        };
        log::warn!(
            "shader pack {name}: not run on OpenGL ES ({program} could not be made); it stays picked"
        );
        self.client.pack_ids = None;
        if let Some(renderer) = &mut self.client.renderer.0 {
            // This dimension is marked loaded without a pack, so it is not built again.
            let _ = renderer.set_shader_pack(dimension, None, &[]);
        }
        let first = {
            let mut said = SAID_UNFIT
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let first = !said.iter().any(|n| n == name);
            if first {
                said.push(name.to_owned());
            }
            first
        };
        if first {
            self.client_system_message(Text::colored(
                format!(
                    "Shader pack {name} can't draw the world on OpenGL ES, so it is off for now. \
                     It runs on Vulkan (Graphics API, in Diagnostics) and stays picked."
                ),
                0xFFAA00,
            ));
        }
        true
    }

    /// The world's resolution, of the screen's: the player's, and no more than Auto's while it
    /// runs a pack that isn't a light one.
    pub(in crate::game) fn world_scale(&self) -> f32 {
        // Dynamic Resolution's scale where it is on, else the setting's.
        let chosen = super::super::frame_autotune::world_scale(
            &self.client.settings.sunrise,
            &self.client.dynamic_resolution,
        ) as f32
            / 100.0;
        match &self.client.shader_choice {
            Some((name, profile))
                if profile == AUTO_PROFILE
                    && !light_shader_pack(name)
                    && !sunrise_shader_api::package::is_pack(
                        &Self::shader_packs_dir().join(name),
                    ) =>
            {
                chosen.min(sunrise_client::graphics::auto_shader_scale())
            }
            _ => chosen,
        }
    }

    /// The device was lost with a pack picked: most likely its frames were too long for the
    /// driver, so the rebuilt renderer starts without it and it stays off at the next start,
    /// unless the player turned the safeguard off (Turn Off Heavy Packs, the Shaders page):
    /// then the pack stays picked and the rebuilt renderer loads it again. The message names the
    /// switch, so a player whose pack keeps turning itself off finds why.
    pub(in crate::game) fn shader_pack_lost_device(&mut self) {
        if self.client.settings.sunrise.shader_pack.is_empty() {
            return;
        }
        self.client.pack_ids = None;
        self.client.pack_making = None;
        if !self.client.settings.sunrise.shader_pack_guard {
            let name = self.client.settings.sunrise.shader_pack.clone();
            log::warn!(
                "shader pack {name}: the graphics device was lost; it stays on (Turn Off Heavy \
                 Packs is off)"
            );
            self.client_system_message(Text::colored(
                format!(
                    "The GPU gave up with shader pack {name}; it stays on (Turn Off Heavy Packs \
                     is off)"
                ),
                0xFFAA00,
            ));
            return;
        }
        let name = std::mem::take(&mut self.client.settings.sunrise.shader_pack);
        log::error!("shader pack {name}: turned off after the graphics device was lost");
        self.client.settings.save(&Self::options_path());
        self.client_system_message(Text::colored(
            format!(
                "Shader pack {name} was too heavy for this device and was turned off. To keep it \
                 on, turn off Turn Off Heavy Packs in Settings > Shaders."
            ),
            0xFF5555,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::unfit_on_gl;

    /// On OpenGL ES a pack whose terrain or final passes were left out doesn't run; one that only
    /// lost a program it can do without (its shadow, a sky) still does.
    #[test]
    fn a_pack_without_its_terrain_or_final_passes_is_unfit_on_gl() {
        let notes = |lines: &[&str]| lines.iter().map(|l| (*l).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            unfit_on_gl(&notes(&[
                "gbuffers_terrain: skipped: TooManyBindings (StorageBuffers, limit 4, count 6)",
                "shadow: skipped: TooManyBindings",
            ])),
            Some("gbuffers_terrain")
        );
        assert_eq!(
            unfit_on_gl(&notes(&[
                "final: skipped: Validation Error (NOPERSPECTIVE_QUALIFIER)"
            ])),
            Some("final")
        );
        assert_eq!(
            unfit_on_gl(&notes(&["shadow: skipped: TooManyBindings"])),
            None
        );
        assert_eq!(
            unfit_on_gl(&notes(&["the hand draws with gbuffers_hand"])),
            None
        );
        assert_eq!(unfit_on_gl(&[]), None);
    }
}

/// Votes from distinct blocks, so adding states cannot change a shared sprite's material.
#[derive(Default)]
struct BlockIdVotes<'a>(BTreeMap<(u32, i32), (bool, std::collections::BTreeSet<&'a str>)>);

impl<'a> BlockIdVotes<'a> {
    fn add(&mut self, layer: u32, id: i32, name: &'a str, sprite: Option<&str>) {
        // Containers share the still sprite. Its fluid owns it just as a block
        // named exactly like its sprite does; a lower container id must not win.
        let owner = sprite
            .and_then(|s| s.strip_prefix("block/"))
            .map(|s| match s {
                "lava_still" | "lava_flow" => "lava",
                "water_still" | "water_flow" => "water",
                _ => s,
            });
        let named = owner == Some(name.strip_prefix("minecraft:").unwrap_or(name));
        let v = self.0.entry((layer, id)).or_default();
        v.0 |= named;
        v.1.insert(name);
    }

    fn write(self, table: &mut [i32]) {
        let mut best = BTreeMap::new();
        for ((layer, id), (named, blocks)) in self.0 {
            let candidate = (named, blocks.len(), -id);
            let b = best.entry(layer).or_insert(candidate);
            if candidate > *b {
                *b = candidate;
            }
        }
        for (layer, (_, _, id)) in best {
            if let Some(slot) = table.get_mut(layer as usize * 2) {
                *slot = -id;
            }
        }
    }
}

#[cfg(test)]
mod block_id_tests {
    use super::BlockIdVotes;

    #[test]
    fn fluid_sprites_keep_their_fluid_material_when_a_container_uses_them() {
        let mut votes = BlockIdVotes::default();
        // Our runtime probe: cauldron 17, lava 29. The lower container id used to
        // win the still sprite's tie, while the flow sprite already read 29.
        for (layer, sprite) in [(0, "lava_still"), (1, "lava_flow")] {
            votes.add(
                layer,
                29,
                "minecraft:lava",
                Some(&format!("block/{sprite}")),
            );
        }
        votes.add(0, 17, "minecraft:lava_cauldron", Some("block/lava_still"));
        // Water's still sprite is also shared by containers and waterlogged models.
        votes.add(2, 31, "minecraft:water", Some("block/water_still"));
        votes.add(2, 17, "minecraft:water_cauldron", Some("block/water_still"));
        votes.add(
            2,
            17,
            "minecraft:other_container",
            Some("block/water_still"),
        );
        let mut table = [-1; 8];
        votes.write(&mut table);
        assert_eq!(table, [29, -1, 29, -1, 31, -1, -1, -1]);
    }

    #[test]
    fn shared_model_sprites_still_use_distinct_blocks_and_the_named_owner() {
        let mut votes = BlockIdVotes::default();
        for _ in 0..20 {
            votes.add(0, 3, "minecraft:many_states", Some("block/shared"));
        }
        votes.add(0, 9, "minecraft:one", Some("block/shared"));
        votes.add(0, 9, "minecraft:two", Some("block/shared"));
        votes.add(1, 20, "minecraft:oak_leaves", Some("block/oak_leaves"));
        votes.add(1, 3, "minecraft:one", Some("block/oak_leaves"));
        votes.add(1, 3, "minecraft:two", Some("block/oak_leaves"));
        let mut table = [-1; 4];
        votes.write(&mut table);
        assert_eq!(table, [9, -1, 20, -1]);
    }
}

/// `mc_Entity` (x, y) of each block sprite layer, as (id, fluid) pairs: terrain vertices carry
/// their sprite layer, not their block. A layer takes the id of the block named like its sprite
/// (`block/oak_leaves` for `oak_leaves`, and still/flow sprites for their fluid), else the id
/// most blocks drawing it share (ties: the lowest); -1 when no block drawing it has one.
/// y is 1 for the fluid sprites, 0 otherwise (`fluid_pairs`).
pub(in crate::game) fn block_id_table(
    pack: &super::super::PackResources,
    client: &crate::game::client_side::resource_tables_client::ClientPackResources,
    ids: &BlockIds,
) -> Vec<i32> {
    let layers = client
        .render
        .sprite_layers
        .values()
        .max()
        .map_or(0, |l| l + 1) as usize;
    let sprite = |name: &str| client.render.sprite_layers.get(name).copied();
    let fluids = ["water_still", "water_flow", "lava_still", "lava_flow"]
        .map(|f| sprite(&format!("minecraft:block/{f}")));
    let mut table = fluid_pairs(layers, fluids.into_iter().flatten());
    if ids.is_empty() {
        return table;
    }
    let registry = pack.assets.registry;
    let catalog = &client.render.model_catalog;
    // (layer, id) -> (a block named like the sprite, the blocks).
    let mut votes = BlockIdVotes::default();
    for i in 0..registry.len() {
        let state_id = sunrise_world::registry::BlockStateId(i as u32);
        let Some(state) = registry.state(state_id) else {
            continue;
        };
        // No tags here: a `%tag` rule reaches no block, as before the tags came.
        let Some(id) = ids.id(
            &state.name,
            |k| state.properties.get(k).map(String::as_str),
            |_| false,
        ) else {
            continue;
        };
        let block = state.name.strip_prefix("minecraft:").unwrap_or(&state.name);
        let mut vote = |layer: u32| {
            votes.add(
                layer,
                id,
                &state.name,
                client.layer_names.get(&layer).map(String::as_str),
            );
        };
        // Fluids draw from their own sprites.
        let fluid = match block {
            "water" => ["water_still", "water_flow"],
            "lava" => ["lava_still", "lava_flow"],
            _ => ["", ""],
        };
        for f in fluid.iter().filter(|f| !f.is_empty()) {
            if let Some(l) = sprite(&format!("minecraft:block/{f}")) {
                vote(l);
            }
        }
        let origin = sunrise_core::position::BlockPos::new(0, 0, 0);
        for (_, model) in catalog.collect(state_id, origin).unwrap_or_default() {
            for face in &model.faces {
                vote(face.layer);
            }
        }
    }
    votes.write(&mut table);
    table
}

/// `layers` (id, fluid) pairs before the ids are known: id -1, and `mc_Entity.y` 1 for the
/// `fluids` layers, 0 for the others. Iris 1.11.7, with probe packs of ours (#10452), gave
/// terrain y 1 on water and lava, and 0 on every other block, whether `block.properties`
/// maps it or not.
fn fluid_pairs(layers: usize, fluids: impl IntoIterator<Item = u32>) -> Vec<i32> {
    let mut table: Vec<i32> = std::iter::repeat_n([-1, 0], layers).flatten().collect();
    for l in fluids {
        if let Some(slot) = table.get_mut(l as usize * 2 + 1) {
            *slot = 1;
        }
    }
    table
}

#[cfg(test)]
mod fluid_pair_tests {
    use super::fluid_pairs;

    /// Iris 1.11.7's `mc_Entity.y` in terrain (probe packs of ours, #10452): 1 on water and
    /// lava, 0 on every other block; the ids start at -1 (no id) until `block.properties` gives
    /// them.
    #[test]
    fn terrain_reads_y_1_on_fluids_and_0_elsewhere() {
        assert_eq!(fluid_pairs(4, [1, 3]), [-1, 0, -1, 1, -1, 0, -1, 1]);
        assert_eq!(fluid_pairs(2, []), [-1, 0, -1, 0]);
    }
}
