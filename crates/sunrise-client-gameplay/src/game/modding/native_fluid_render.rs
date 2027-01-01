//! Still-fluid boxes under a block entity's pose (`BlockEntityDrawContext::fluid_box`), drawn
//! with their own sorted translucent material (`FLUID_OVERLAY`).
use super::native_block_entity_draw::BlockEntityDraw;
use mod_api::{FluidBoxOptions, FluidStack};
use sunrise_client::{
    fluid_render::{NativeFluidRenderOptions, fluid_box, fluid_light},
    gfx::FLUID_OVERLAY,
    mesher::Vertex,
};

/// What a fluid draws as in a `fluid_box`: its sprite's layer, its `0xAARRGGBB` tint and its
/// block light.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) struct FluidBoxLook {
    layer: u32,
    tint: u32,
    luminosity: u8,
}

/// Cached fluid look shared by `fluid_box` (warm zero-allocation `Copy` of `box_look`) and `fluid_look` (clones the stitched blocks-atlas `sprite` key).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::game) struct ResolvedFluidLook {
    pub(super) box_look: FluidBoxLook,
    pub(super) sprite: String,
}

impl ResolvedFluidLook {
    pub(super) fn to_api(&self) -> mod_api::FluidLook {
        mod_api::FluidLook::new(
            self.sprite.clone(),
            self.box_look.tint,
            self.box_look.luminosity,
        )
    }
}

/// Maps flowing fluid IDs to their source fluid ID so both share one still appearance.
fn source_fluid_id_for(id: &str, kind: Option<sunrise_world::fluid::FluidKind>) -> &str {
    use sunrise_world::fluid::FluidKind;
    match kind {
        Some(FluidKind::FlowingWater) => "minecraft:water",
        Some(FluidKind::FlowingLava) => "minecraft:lava",
        Some(FluidKind::ModFlowing(fluid)) => fluid.get().id.as_str(),
        _ => id,
    }
}

impl crate::game::ClientGame<'_> {
    /// Draws `stack` as a still fluid filling `bounds` under `draw`'s pose, sampling the fluid's
    /// still sprite from the block sprite arrays. See `BlockEntityDrawContext::fluid_box`.
    pub(in crate::game) fn native_draw_fluid_box(
        &self,
        draw: &mut BlockEntityDraw<'_>,
        stack: &FluidStack,
        bounds: [f32; 6],
        options: FluidBoxOptions,
    ) {
        if stack.amount == 0 {
            return;
        }
        let Some(key) = stack.key() else {
            return;
        };
        let Some(look) = self.client.standalone_geometry.with_fluid_look(
            mod_api::__private::parts_installation::fluid_key_slot(key),
            || self.resolve_fluid_look_in(key, &self.client.client_pack.render.sprite_layers),
            |look| look.map(|resolved| resolved.box_look),
        ) else {
            return;
        };
        draw_fluid_box(draw, look, stack, bounds, options);
    }

    /// Still-fluid appearance matching `BlockEntityDrawContext::fluid_box` (`ClientRenderClientHost::fluid_look`).
    pub(in crate::game) fn fluid_look(&self, fluid: &FluidStack) -> Option<mod_api::FluidLook> {
        if fluid.amount == 0 {
            return None;
        }
        let key = fluid.key()?;
        if let Some(stitching) = self.client.stitching_block_atlas.0.as_ref() {
            return self
                .resolve_fluid_look_in(key, &stitching.sprite_layers)
                .map(|resolved| resolved.to_api());
        }
        self.client.standalone_geometry.with_fluid_look(
            mod_api::__private::parts_installation::fluid_key_slot(key),
            || self.resolve_fluid_look_in(key, &self.client.client_pack.render.sprite_layers),
            |look| look.map(ResolvedFluidLook::to_api),
        )
    }

    /// Resolves `key` (mapping flowing IDs to their source) against blocks-atlas `layers`.
    fn resolve_fluid_look_in(
        &self,
        key: mod_api::FluidKey,
        layers: &std::collections::BTreeMap<String, u32>, // LOOKUP
    ) -> Option<ResolvedFluidLook> {
        let id = mod_api::__private::fluid_id(key)?;
        let source_id = source_fluid_id_for(id, sunrise_world::fluid::FluidKind::from_name(id));
        let luminosity =
            super::native_block_tables::BlockTables::new(&self.common.res, &self.common.pack)
                .fluid_type_properties(key)
                .map_or(0, |properties| properties.light_level);
        fluid_box_look(
            source_id,
            sunrise_sim::mod_content::fluid_look(source_id).as_ref(),
            luminosity,
            |sprite| {
                layers
                    .get(sprite)
                    .or_else(|| layers.get(sprite.strip_prefix("minecraft:")?))
                    .copied()
            },
        )
    }
}

/// Resolves fluid `id` (mapping vanilla flowing IDs to their source) to its stitched blocks-atlas key, layer, tint, and `luminosity`; falls back to `missingno` when no look or atlas entry exists, or `None` for `minecraft:empty` or an unloaded atlas.
pub(super) fn fluid_box_look(
    id: &str,
    look: Option<&sunrise_mod_package::content::FluidLook>,
    luminosity: u8,
    sprite_layer: impl Fn(&str) -> Option<u32>,
) -> Option<ResolvedFluidLook> {
    let (sprite, tint) = match id {
        "minecraft:empty" => return None,
        "minecraft:water" | "minecraft:flowing_water" => {
            ("minecraft:block/water_still", 0xFF3F_76E4)
        }
        "minecraft:lava" | "minecraft:flowing_lava" => ("minecraft:block/lava_still", 0xFFFF_FFFF),
        _ => match look {
            Some(look) => (
                look.sprite
                    .as_deref()
                    .unwrap_or(sunrise_client::fluid_models::FLAT_SPRITE),
                super::native_panel_recipes::fluid_tint(id, look.tint),
            ),
            None => ("minecraft:missingno", 0xFFFF_FFFF),
        },
    };
    let (resolved_sprite, layer) = match sprite_layer(sprite) {
        Some(layer) => (sprite, layer),
        None => ("minecraft:missingno", sprite_layer("minecraft:missingno")?),
    };
    Some(ResolvedFluidLook {
        box_look: FluidBoxLook {
            layer,
            tint,
            luminosity,
        },
        sprite: resolved_sprite
            .strip_prefix("minecraft:")
            .unwrap_or(resolved_sprite)
            .to_owned(),
    })
}

pub(super) fn draw_fluid_box(
    draw: &mut BlockEntityDraw<'_>,
    FluidBoxLook {
        layer,
        tint,
        luminosity,
    }: FluidBoxLook,
    stack: &FluidStack,
    bounds: [f32; 6],
    options: FluidBoxOptions,
) {
    if stack.amount == 0 {
        return;
    }
    let pose = draw.pose();
    if !pose.is_finite() {
        return;
    }
    let light = fluid_light(draw.light(), luminosity);
    let argb = options.argb.unwrap_or(tint);
    // The vertex colour is ABGR.
    let color = (argb & 0xFF00_FF00) | ((argb >> 16) & 0xFF) | ((argb & 0xFF) << 16);
    let options = NativeFluidRenderOptions {
        argb: options.argb,
        render_bottom: options.render_bottom,
        uv_shrink_ratio: options.uv_shrink_ratio,
    };
    let mut scope = draw.quad_scope();
    if !scope.has_room() {
        return;
    }
    fluid_box(bounds, pose, options, |quad| {
        let submitted = quad.map(|v| Vertex {
            pos: v.pos,
            uv: v.uv,
            layer: FLUID_OVERLAY,
            color,
            light,
            // The source TRANSLUCENT shader does not use normals for lighting.
            normal: [0; 4],
            glint_uv: [layer as f32, 0.0],
        });
        scope.submit_quad(submitted)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Mat4, Vec3};
    use sunrise_client::block_entity_render::diffuse_lights;

    fn stack(amount: u32) -> FluidStack {
        FluidStack::new(mod_api::__private::parts_installation::fluid_key(0), amount)
    }

    /// A frame a block east of the camera, lit by sky 12 and block 3.
    fn frame() -> BlockEntityDraw<'static> {
        BlockEntityDraw::posed(
            0.0,
            0,
            0x30C0,
            [0; 3],
            Mat4::from_translation(Vec3::X),
            diffuse_lights(false),
            Vec::new(),
        )
    }

    fn drawn(id: &str, amount: u32, bounds: [f32; 6], options: FluidBoxOptions) -> Vec<Vertex> {
        let mut draw = frame();
        if let Some(look) = look(id, |sprite| {
            Some(if sprite == "minecraft:missingno" {
                1
            } else {
                7
            })
        }) {
            draw_fluid_box(&mut draw, look, &stack(amount), bounds, options);
        }
        draw.into_vertices()
    }

    /// Resolve the fixture's fluid appearance without an installed registry.
    fn look(id: &str, sprite_layer: impl Fn(&str) -> Option<u32>) -> Option<FluidBoxLook> {
        let light = if id == "minecraft:lava" { 15 } else { 0 };
        fluid_box_look(id, None, light, sprite_layer).map(|resolved| resolved.box_look)
    }

    fn honey() -> sunrise_mod_package::content::FluidLook {
        sunrise_mod_package::content::FluidLook {
            id: "test:honey".into(),
            sprite: Some("test:block/honey".into()),
            tint: Some(0xC0FF_AA00),
            world: None,
            bucket_item: None,
            measures: Default::default(),
            camera: Default::default(),
        }
    }

    #[test]
    fn water_tiles_under_the_pose_in_its_own_material_with_the_stack_tint() {
        let vertices = drawn(
            "minecraft:water",
            1000,
            [0.0, 0.0, 0.0, 2.0, 1.0, 1.0],
            FluidBoxOptions::new(false, 0.0),
        );
        // Two tiles on top, front, back; one on each end; the bottom left out.
        assert_eq!(vertices.len(), (2 + 2 + 2 + 1 + 1) * 4);
        assert!(vertices.iter().all(|v| v.layer == FLUID_OVERLAY
            && v.glint_uv == [7.0, 0.0]
            && v.color == 0xFFE4_763F
            && v.light == 0x30C0));
        // The pose moved the box a block east: x spans 1..=3.
        let xs = vertices.iter().map(|v| v.pos[0]);
        assert_eq!(xs.clone().fold(f32::MAX, f32::min), 1.0);
        assert_eq!(xs.fold(f32::MIN, f32::max), 3.0);
    }

    #[test]
    fn lava_raises_block_light_and_an_explicit_tint_replaces_the_stack_tint() {
        let vertices = drawn(
            "minecraft:lava",
            1,
            [0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            FluidBoxOptions::new(true, 0.0).with_argb(0x8011_2233),
        );
        assert_eq!(vertices.len(), 6 * 4);
        // Sky 12 kept, block light 3 raised to lava's 15.
        assert!(
            vertices
                .iter()
                .all(|v| v.light == 0xF0C0 && v.color == 0x8033_2211)
        );
    }

    #[test]
    fn empty_invalid_and_missing_sprite_fallback_behaviour() {
        let unit = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let options = FluidBoxOptions::new(true, 0.0);
        // Empty fluid, empty stack, reversed bounds and non-finite bounds draw nothing.
        for (amount, bounds, options) in [
            (1000, [1.0, 0.0, 0.0, 0.0, 1.0, 1.0], options),
            (1000, [0.0, 0.0, 0.0, f32::NAN, 1.0, 1.0], options),
            (0, [f32::NAN; 6], options),
            (1000, unit, FluidBoxOptions::new(true, f32::NAN)),
        ] {
            let vertices = drawn("minecraft:water", amount, bounds, options);
            assert!(vertices.is_empty(), "{bounds:?} {options:?}");
        }
        assert_eq!(
            fluid_box_look("minecraft:empty", None, 0, |_| Some(7)),
            None
        );

        // A registered fluid with no look draws with `minecraft:missingno` and white tint.
        let vertices = drawn("test:potion", 1000, unit, options);
        assert_eq!(vertices.len(), 6 * 4);
        assert!(
            vertices
                .iter()
                .all(|v| v.glint_uv == [1.0, 0.0] && v.color == 0xFFFF_FFFF)
        );

        // A missing sprite falls back to `minecraft:missingno`.
        assert_eq!(
            look("minecraft:lava", |sprite| {
                (sprite == "minecraft:missingno").then_some(1)
            }),
            Some(FluidBoxLook {
                layer: 1,
                tint: 0xFFFF_FFFF,
                luminosity: 15,
            })
        );
        // When even `minecraft:missingno` is absent, look resolution returns `None`.
        assert_eq!(look("minecraft:lava", |_| None), None);

        // Unclamped shrink ratio and large coordinates emit without invented caps.
        let vertices = drawn(
            "minecraft:water",
            1000,
            [2_000_000.0, 0.0, 0.0, 2_000_001.0, 1.0, 1.0],
            FluidBoxOptions::new(true, 1.5),
        );
        assert_eq!(vertices.len(), 6 * 4);

        // Hitting the device-derived combined batch budget stops cleanly at whole quads without
        // partial vertices, accounting for quads already reserved by other draw sources.
        let capacity = sunrise_client::gfx::EntityQuadCapacity::from_max_buffer_size(
            sunrise_client::gfx::EntityQuadCapacity::VERTEX_QUAD_BYTES * 5,
        );
        let mut draw = frame().with_quad_budget(capacity, 3);
        let look = look("minecraft:water", |_| Some(7)).unwrap();
        draw_fluid_box(
            &mut draw,
            look,
            &stack(1000),
            [0.0, 0.0, 0.0, 10.0, 1.0, 10.0],
            options,
        );
        assert_eq!(draw.into_vertices().len(), 8);

        // An overflowing pose skips invalid wide spans without enumerating them while retaining
        // valid neighboring tiles.
        let mut wide_overflow = BlockEntityDraw::posed(
            0.0,
            0,
            0x30C0,
            [0; 3],
            Mat4::from_scale(glam::Vec3::new(1.0, 1e38, 1.0)),
            diffuse_lights(false),
            Vec::new(),
        );
        draw_fluid_box(
            &mut wide_overflow,
            look,
            &stack(1000),
            [0.0, 10.0, 0.0, 1_000_000.0, 11.0, 1_000_000.0],
            options,
        );
        assert!(wide_overflow.into_vertices().is_empty());

        let mut partial_overflow = BlockEntityDraw::posed(
            0.0,
            0,
            0x30C0,
            [0; 3],
            Mat4::from_scale(glam::Vec3::new(1e38, 1e38, 1.0)),
            diffuse_lights(false),
            Vec::new(),
        );
        draw_fluid_box(
            &mut partial_overflow,
            look,
            &stack(1000),
            [0.0, 0.0, 0.0, 1_000_000.0, 10.0, 1.0],
            options,
        );
        assert_eq!(partial_overflow.into_vertices().len(), 24 * 4);
    }

    #[test]
    fn a_mod_fluid_draws_its_look_and_a_stack_with_components_draws_the_same() {
        let layers = |sprite: &str| (sprite == "test:block/honey").then_some(9);
        let honey = honey();
        let plain = stack(1000);
        let with_components = {
            use sunrise_core::nbt::{Compound, Tag};
            let mut components = Compound::new();
            components.insert(
                "minecraft:custom_data".into(),
                Tag::Compound(Compound::new()),
            );
            FluidStack {
                components: Some(Box::new(components.into())),
                ..stack(1000)
            }
        };
        let drawn_with = |stack: &FluidStack, options| {
            let mut draw = frame();
            let look = fluid_box_look("test:potion", Some(&honey), 15, layers)
                .unwrap()
                .box_look;
            draw_fluid_box(
                &mut draw,
                look,
                stack,
                [0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                options,
            );
            draw.into_vertices()
        };
        let options = FluidBoxOptions::new(true, 0.0);
        let vertices = drawn_with(&plain, options);
        assert_eq!(vertices.len(), 6 * 4);
        // The look's sprite layer and its 0xAARRGGBB tint as ABGR; block light raised from the
        // draw's to the look's own light level 15.
        let lit = fluid_light(0x30C0, 15);
        assert_ne!(lit, 0x30C0);
        assert!(
            vertices
                .iter()
                .all(|v| v.glint_uv == [9.0, 0.0] && v.color == 0xC000_AAFF && v.light == lit)
        );
        // Components change nothing, and `argb` still replaces the look's tint.
        let same = drawn_with(&with_components, options);
        assert_eq!(same.len(), vertices.len());
        assert!(same.iter().zip(&vertices).all(|(a, b)| {
            (a.pos, a.color, a.light, a.glint_uv) == (b.pos, b.color, b.light, b.glint_uv)
        }));
        let argb = drawn_with(&plain, options.with_argb(0x8011_2233));
        assert!(argb.iter().all(|v| v.color == 0x8033_2211));
    }

    #[test]
    fn a_look_with_no_sprite_draws_its_tint_flat() {
        let flat = sunrise_mod_package::content::FluidLook {
            sprite: None,
            ..honey()
        };
        let layers = |sprite: &str| (sprite == "sunrise:flat_color").then_some(4);
        assert_eq!(
            fluid_box_look("test:honey", Some(&flat), 0, layers),
            Some(ResolvedFluidLook {
                box_look: FluidBoxLook {
                    layer: 4,
                    tint: 0xC0FF_AA00,
                    luminosity: 0,
                },
                sprite: "sunrise:flat_color".into(),
            })
        );
        // No tint is the colour `DrawContext::fluid` draws: an opaque mid grey.
        let plain = sunrise_mod_package::content::FluidLook { tint: None, ..flat };
        assert_eq!(
            fluid_box_look("test:honey", Some(&plain), 0, layers).map(|look| look.box_look.tint),
            Some(0xFF9A_9A9A)
        );
    }

    #[test]
    fn fluid_look_api_reports_sprite_tint_and_light_for_vanilla_mod_and_fallback_fluids() {
        let all_present = |sprite: &str| {
            Some(if sprite == "minecraft:missingno" {
                1
            } else {
                7
            })
        };
        let api = |id: &str,
                   declared: Option<&sunrise_mod_package::content::FluidLook>,
                   light: u8,
                   layers: &dyn Fn(&str) -> Option<u32>| {
            fluid_box_look(id, declared, light, layers).map(|resolved| resolved.to_api())
        };
        assert_eq!(
            api("minecraft:water", None, 0, &all_present),
            Some(mod_api::FluidLook::new(
                "block/water_still".into(),
                0xFF3F_76E4,
                0,
            ))
        );
        assert_eq!(
            api("minecraft:flowing_water", None, 0, &all_present),
            Some(mod_api::FluidLook::new(
                "block/water_still".into(),
                0xFF3F_76E4,
                0,
            ))
        );
        assert_eq!(
            api("minecraft:lava", None, 15, &all_present),
            Some(mod_api::FluidLook::new(
                "block/lava_still".into(),
                0xFFFF_FFFF,
                15,
            ))
        );
        assert_eq!(
            api("minecraft:flowing_lava", None, 15, &all_present),
            Some(mod_api::FluidLook::new(
                "block/lava_still".into(),
                0xFFFF_FFFF,
                15,
            ))
        );
        let honey = honey();
        assert_eq!(
            api("test:honey", Some(&honey), 6, &all_present),
            Some(mod_api::FluidLook::new(
                "test:block/honey".into(),
                0xC0FF_AA00,
                6,
            ))
        );
        // An absent sprite falls back to `missingno`, keeping the fluid's own tint and light.
        let missing_only = |sprite: &str| (sprite == "minecraft:missingno").then_some(1);
        assert_eq!(
            api("test:honey", Some(&honey), 6, &missing_only),
            Some(mod_api::FluidLook::new("missingno".into(), 0xC0FF_AA00, 6,))
        );
        // A registered fluid with no look falls back to `missingno` and white tint.
        assert_eq!(
            api("test:potion", None, 3, &all_present),
            Some(mod_api::FluidLook::new("missingno".into(), 0xFFFF_FFFF, 3,))
        );
        // `minecraft:empty` and a missing atlas both answer `None`.
        assert_eq!(api("minecraft:empty", None, 0, &all_present), None);
        assert_eq!(api("minecraft:water", None, 0, &|_| None), None);
    }

    #[test]
    fn fluid_look_reports_stitched_blocks_atlas_key_including_failed_load_fallbacks() {
        let mut sprites = sunrise_client::sprites::Sprites::new(
            sunrise_client::resource_source::ResourceSource::default(),
        );
        let missingno_layer = sprites.insert_in_blocks("minecraft:missingno").unwrap();
        let broken_layer = sprites.insert_in_blocks("test:block/broken_honey").unwrap();
        let flat_layer = sprites
            .insert_flat(sunrise_client::fluid_models::FLAT_SPRITE)
            .unwrap();
        assert_ne!(broken_layer, missingno_layer);

        let broken_look = sunrise_mod_package::content::FluidLook {
            id: "test:broken_honey".into(),
            sprite: Some("test:block/broken_honey".into()),
            ..honey()
        };
        let absent_look = sunrise_mod_package::content::FluidLook {
            id: "test:absent_honey".into(),
            sprite: Some("test:block/never_stitched".into()),
            ..honey()
        };
        let flat_look = sunrise_mod_package::content::FluidLook {
            id: "test:flat_honey".into(),
            sprite: None,
            ..honey()
        };

        let layers = &sprites.layers;
        let lookup = |sprite: &str| {
            layers
                .get(sprite)
                .or_else(|| layers.get(sprite.strip_prefix("minecraft:")?))
                .copied()
        };
        let broken = fluid_box_look("test:broken_honey", Some(&broken_look), 4, lookup).unwrap();
        let absent = fluid_box_look("test:absent_honey", Some(&absent_look), 4, lookup).unwrap();
        let flat = fluid_box_look("test:flat_honey", Some(&flat_look), 4, lookup).unwrap();

        // A failed blocks-atlas insert stitches a checkerboard under the requested ID, so `fluid_look` returns that key.
        assert_eq!(broken.sprite, "test:block/broken_honey");
        assert_eq!(broken.box_look.layer, broken_layer);
        // Only a sprite absent from `sprite_layers` falls back to `missingno`.
        assert_eq!(absent.sprite, "missingno");
        assert_eq!(absent.box_look.layer, missingno_layer);
        assert_eq!(flat.sprite, "sunrise:flat_color");
        assert_eq!(flat.box_look.layer, flat_layer);

        let mut render = sunrise_client::assets::RenderAssets::unpublished();
        render.sprite_layers = sprites.layers;
        for (resolved, expected_layer) in [
            (&broken, broken_layer),
            (&absent, missingno_layer),
            (&flat, flat_layer),
        ] {
            let api = resolved.to_api();
            let sprite_ref =
                sunrise_client::block_sprites::texture_at(&render, u32::MAX, &api.sprite)
                    .expect("returned sprite key must resolve in blocks atlas texture_sprites");
            assert_eq!(sprite_ref.layer, expected_layer);
        }
    }

    #[test]
    #[ignore = "daily"]
    fn host_fluid_look_matches_fluid_box_for_vanilla_and_empty_stacks() {
        use mod_api::prelude::ClientRenderClientHost;
        use mod_api::{ClientReloadHost, FluidIdentity, FluidLook, FluidStack};

        sunrise_gameplay_common::game::in_own_process(
            "game::client_side::native_fluid_render::tests::host_fluid_look_matches_fluid_box_for_vanilla_and_empty_stacks",
            || {
                crate::game::native_entity_refs::tests::with_game_role_client(
                    crate::prepared_test_root::prepared_root(&[]),
                    sunrise_gameplay_common::game::execution_role::ExecutionRole::Client,
                    |game| {
                        let water_key = mod_api::__private::fluid_key("minecraft:water").unwrap();
                        let flowing_water_key =
                            mod_api::__private::fluid_key("minecraft:flowing_water").unwrap();
                        let lava_key = mod_api::__private::fluid_key("minecraft:lava").unwrap();
                        let flowing_lava_key =
                            mod_api::__private::fluid_key("minecraft:flowing_lava").unwrap();
                        let empty_key = mod_api::__private::fluid_key("minecraft:empty").unwrap();

                        let water = FluidStack::new(water_key, 1000);
                        let flowing_water = FluidStack::new(flowing_water_key, 1000);
                        let lava = FluidStack::new(lava_key, 250);
                        let flowing_lava = FluidStack::new(flowing_lava_key, 250);
                        let zero_water = FluidStack::new(water_key, 0);
                        let empty = FluidStack::new(empty_key, 1000);
                        let unresolved = FluidStack {
                            fluid: FluidIdentity::of_name("test:no_such_fluid").unwrap(),
                            amount: 1000,
                            components: None,
                        };

                        game.with_here(|game, lp| {
                            let host = crate::game::client_side::ClientAt { g: game, lp };
                            let water_look = ClientRenderClientHost::fluid_look(&host, &water)
                                .expect("water look resolves");
                            assert_eq!(
                                water_look,
                                FluidLook::new("block/water_still".into(), 0xFF3F_76E4, 0)
                            );
                            assert_eq!(
                                ClientRenderClientHost::fluid_look(&host, &flowing_water),
                                Some(water_look.clone())
                            );
                            assert!(
                                ClientRenderClientHost::texture_sprites(
                                    &host,
                                    &[&water_look.sprite]
                                )[0]
                                .is_some(),
                                "returned sprite must be present in the blocks atlas"
                            );

                            let lava_look = ClientRenderClientHost::fluid_look(&host, &lava)
                                .expect("lava look resolves");
                            assert_eq!(
                                lava_look,
                                FluidLook::new("block/lava_still".into(), 0xFFFF_FFFF, 15)
                            );
                            assert_eq!(
                                ClientRenderClientHost::fluid_look(&host, &flowing_lava),
                                Some(lava_look.clone())
                            );
                            assert_eq!(ClientReloadHost::fluid_look(&host, &lava), Some(lava_look));

                            assert_eq!(
                                ClientRenderClientHost::fluid_look(&host, &zero_water),
                                None
                            );
                            assert_eq!(ClientRenderClientHost::fluid_look(&host, &empty), None);
                            assert_eq!(
                                ClientRenderClientHost::fluid_look(&host, &unresolved),
                                None
                            );
                        });
                    },
                );
            },
        );
    }
}
