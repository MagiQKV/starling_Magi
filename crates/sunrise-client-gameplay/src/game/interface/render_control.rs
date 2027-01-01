//! Control-socket commands for inspecting rendering: place blocks without
//! updates (`setblock`, `fill`) to build test scenes.
use crate::game::ClientGame;
use serde_json::{Value, json};
use sunrise_core::random::RandomSource;
use sunrise_game_data::Result;
use sunrise_world::registry::BlockStateId;

pub const HELP: &[&str] = &[
    "setblock X Y Z STATE           set a block state (name[prop=value,...]) without updates",
    "fill X1 Y1 Z1 X2 Y2 Z2 STATE   fill a box with a block state without updates",
    "particle NAME X Y Z [DX DY DZ] [COUNT]  spawn particles (vanilla /particle spread)",
    "signedit X Y Z [front|back]    open the sign editor for the sign at X Y Z",
    "section-draws [flat|indirect|direct]  how terrain sections are drawn: flat, indirect multi-draws or a call per section (A/B checks); replies the mode",
    "sky-order [early|late]         the vanilla sky before or after solid terrain, on Android's Vulkan (A/B checks); replies the mode",
    "section-layout compact|wide    solid quads' layout in the arena, all meshed again (A/B checks); replies compact",
    "section-cull [on|off]          occlusion culling of solid sections (A/B checks); replies the mode",
    "static-cutout [on|off]         cutouts without their fade while nothing fades, on Adreno's Vulkan (A/B checks); replies the mode",
    "section-sides [on|off]         leave out solid quads facing away from the eye (A/B checks); replies the mode",
    "gpu-culling [on|off|auto]     GPU Culling as its setting sets it, not saved (A/B checks); replies the mode",
    "render-capture on|off|DIR      keep copies of the meshes drawn (on), or write the next frame's scene to DIR for scene_replay",
    "settled-terrain [on|off]       less work for whole sections without RGSS, on Adreno's Vulkan (A/B checks); replies the mode",
];

impl ClientGame<'_> {
    pub(in crate::game::client_side) fn settled_terrain_command(
        &mut self,
        words: &[&str],
    ) -> Result<Option<Value>> {
        let r = self.client.renderer.0.as_mut().ok_or("no renderer")?;
        match words.get(1).copied() {
            None => {}
            Some("on") => r.set_settled_terrain(true)?,
            Some("off") => r.set_settled_terrain(false)?,
            Some(other) => return Err(format!("unknown settled terrain mode {other}").into()),
        }
        Ok(Some(
            json!({ "ok": true, "settled_terrain": r.settled_terrain_on(),
                "single_pass_active": r.settled_single_active }),
        ))
    }
    /// Parse `name[k=v,...]` into a registry state (defaults for missing properties).
    fn parse_state(&self, text: &str) -> Result<BlockStateId> {
        parse_state(self.common.pack.assets.registry, text)
    }
    pub(in crate::game::client_side) fn sky_order_command(
        &mut self,
        words: &[&str],
    ) -> Result<Option<Value>> {
        let r = self.client.renderer.0.as_mut().ok_or("no renderer")?;
        match words.get(1).copied() {
            None => {}
            Some("early") => r.set_late_sky(false)?,
            Some("late") => r.set_late_sky(true)?,
            Some(other) => return Err(format!("unknown sky order {other}").into()),
        }
        Ok(Some(json!({ "ok": true, "late": r.late_sky_on() })))
    }
    pub(in crate::game::client_side) fn render_command(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        words: &[&str],
    ) -> Result<Option<Value>> {
        let int = |i: usize| -> Result<i32> {
            Ok(words
                .get(i)
                .ok_or_else(|| format!("missing argument {i}"))?
                .parse::<i32>()?)
        };
        match words[0] {
            "setblock" => {
                let state = self.parse_state(words.get(4).ok_or("missing state")?)?;
                lp.common.lv.world.set(int(1)?, int(2)?, int(3)?, state)?;
                Ok(Some(json!({ "ok": true, "state": state.0 })))
            }
            "fill" => {
                let state = self.parse_state(words.get(7).ok_or("missing state")?)?;
                let (a, b) = ([int(1)?, int(2)?, int(3)?], [int(4)?, int(5)?, int(6)?]);
                let mut count = 0;
                for x in a[0].min(b[0])..=a[0].max(b[0]) {
                    for y in a[1].min(b[1])..=a[1].max(b[1]) {
                        for z in a[2].min(b[2])..=a[2].max(b[2]) {
                            lp.common.lv.world.set(x, y, z, state)?;
                            count += 1;
                        }
                    }
                }
                Ok(Some(json!({ "ok": true, "blocks": count })))
            }
            "particle" => {
                use sunrise_level::particle_options::{ParticleOptions, ParticleType};
                let ty = ParticleType::from_name(words.get(1).ok_or("missing particle")?)
                    .ok_or("unknown particle type")?;
                let num = |i: usize, default: f64| -> Result<f64> {
                    Ok(words.get(i).map_or(Ok(default), |w| w.parse::<f64>())?)
                };
                let at = [num(2, 0.0)?, num(3, 0.0)?, num(4, 0.0)?];
                let delta = [num(5, 0.0)?, num(6, 0.0)?, num(7, 0.0)?];
                let count = num(8, 1.0)? as u32;
                let options = match ty {
                    ParticleType::Dust => ParticleOptions::dust([1.0, 0.0, 0.0], 1.0),
                    ParticleType::Block
                    | ParticleType::FallingDust
                    | ParticleType::DustPillar
                    | ParticleType::BlockMarker => {
                        ParticleOptions::block(ty, "block/stone".into(), 0x808080)
                    }
                    ParticleType::Item => self.item_particle(
                        lp,
                        &sunrise_items::items::ItemStack::new("minecraft:apple", 1),
                    ),
                    ParticleType::ItemSlime
                    | ParticleType::ItemSnowball
                    | ParticleType::ItemCobweb => {
                        self.ensure_item_particle_sprites(lp);
                        ParticleOptions::simple(ty)
                    }
                    _ => ParticleOptions::simple(ty),
                };
                // ServerLevel.sendParticles: count 0 uses the delta as velocity.
                if count == 0 {
                    self.client.particles.0.create(&options, at, delta);
                }
                for _ in 0..count {
                    let r = self.client.particles.0.random();
                    let p = [
                        at[0] + r.next_gaussian() * delta[0],
                        at[1] + r.next_gaussian() * delta[1],
                        at[2] + r.next_gaussian() * delta[2],
                    ];
                    self.client.particles.0.create(&options, p, [0.0; 3]);
                }
                Ok(Some(
                    json!({ "ok": true, "live": self.client.particles.0.len() }),
                ))
            }
            "signedit" => {
                let key = (int(1)?, int(2)?, int(3)?);
                let state = lp.common.lv.world.block(key.0, key.1, key.2);
                let entity = self
                    .new_block_entity_for_state(lp, state)
                    .filter(|e| matches!(e, sunrise_level::containers::BlockEntity::Sign(_)))
                    .ok_or("no sign there")?;
                lp.common
                    .lv
                    .world
                    .block_entities
                    .get_or_insert_with(key, || entity);
                self.open_sign_editor(lp, key, words.get(4) != Some(&"back"));
                Ok(Some(json!({ "ok": true })))
            }
            other => Err(format!("unknown render command {other}").into()),
        }
    }
    pub(super) fn static_cutout_command(&mut self, words: &[&str]) -> Result<Option<Value>> {
        let r = self.client.renderer.0.as_mut().ok_or("no renderer")?;
        match words.get(1).copied() {
            None => {}
            Some("on") => r.set_static_cutout(true)?,
            Some("off") => r.set_static_cutout(false)?,
            Some(other) => return Err(format!("unknown static cutout mode {other}").into()),
        }
        Ok(Some(
            json!({ "ok": true, "static_cutout": r.static_cutout_on() }),
        ))
    }
}

/// Parse `name[k=v,...]` into a registry state (defaults for missing properties).
pub(in crate::game::client_side) fn parse_state(
    registry: &sunrise_world::registry::BlockRegistry,
    text: &str,
) -> Result<BlockStateId> {
    let (name, props) = match text.split_once('[') {
        Some((n, rest)) => (n, rest.trim_end_matches(']')),
        None => (text, ""),
    };
    let name = if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    };
    let default = registry
        .default_state(&name)
        .ok_or_else(|| format!("unknown block {name}"))?;
    let mut state = registry
        .state(default)
        .ok_or("missing default state")?
        .clone();
    for pair in props.split(',').filter(|p| !p.is_empty()) {
        let (k, v) = pair
            .split_once('=')
            .ok_or_else(|| format!("bad property {pair}"))?;
        if !state.properties.contains_key(k) {
            return Err(format!("{name} has no property {k}").into());
        }
        state.properties.insert(k.to_owned(), v.to_owned());
    }
    Ok(registry.resolve(&state)?)
}

use sunrise_gameplay_common::game::native_hooks::SharedGameExt1 as _;
