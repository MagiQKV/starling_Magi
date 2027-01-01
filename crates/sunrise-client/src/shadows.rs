//! Entity shadows (`EntityRenderer.extractShadow` + `ShadowFeatureRenderer`):
//! `misc/shadow.png` projected onto block collision bounds under
//! an entity, faded by camera distance, depth below the entity and the light
//! at each block.
use crate::{
    blocks::BlockFacts, display_render::TextDisplayData, hud::Rect, mesher::Vertex, world::World,
};
use glam::DVec3;
use mod_api::__private::entity_types as t;
use mod_api::EntityTypeKey;
use sunrise_sim::store::classes_generated::{KINDS, kind_spec};
use sunrise_sim::store::family::Family;

/// Resolve renderer metadata once while loading a registered content mob type.
pub(crate) fn content_shadow(row: &serde_json::Value) -> Option<(f32, f32)> {
    let template = row["template"].as_str()?;
    let id = template.strip_prefix("minecraft:").unwrap_or(template);
    let kind = KINDS
        .iter()
        .find(|spec| spec.id.strip_prefix("minecraft:") == Some(id))?
        .kind;
    // EntityRenderer's defaults: shadowRadius 0, shadowStrength 1.
    let (radius, strength) = renderer_shadow(kind).unwrap_or((0.0, 1.0));
    Some((
        row["shadow_radius"].as_f64().map_or(radius, |v| v as f32),
        row["shadow_strength"]
            .as_f64()
            .map_or(strength, |v| v as f32),
    ))
}

/// The vanilla renderer's constructor shadow radius and strength for `kind`; `None` when its renderer casts none.
pub fn renderer_shadow(kind: EntityTypeKey) -> Option<(f32, f32)> {
    let radius = match kind {
        t::ITEM | t::EXPERIENCE_ORB => return Some((0.15, 0.75)),
        t::TADPOLE => 0.14,
        t::TROPICAL_FISH => 0.15,
        t::PUFFERFISH => 0.2,
        t::BAT | t::SLIME | t::MAGMA_CUBE | t::SULFUR_CUBE => 0.25,
        t::CHICKEN
        | t::COD
        | t::ENDERMITE
        | t::FROG
        | t::PARROT
        | t::RABBIT
        | t::SILVERFISH
        | t::VEX => 0.3,
        t::ALLAY | t::ARMADILLO | t::BEE | t::CAT | t::FOX | t::OCELOT | t::SALMON => 0.4,
        t::AXOLOTL
        | t::BLAZE
        | t::BOGGED
        | t::BREEZE
        | t::COPPER_GOLEM
        | t::CREEPER
        | t::DROWNED
        | t::ENDERMAN
        | t::EVOKER
        | t::GUARDIAN
        | t::HUSK
        | t::ILLUSIONER
        | t::MANNEQUIN
        | t::PARCHED
        | t::PIGLIN
        | t::PIGLIN_BRUTE
        | t::PILLAGER
        | t::PLAYER
        | t::SKELETON
        | t::SNOW_GOLEM
        | t::STRAY
        | t::STRIDER
        | t::VILLAGER
        | t::VINDICATOR
        | t::WANDERING_TRADER
        | t::WITCH
        | t::WITHER_SKELETON
        | t::WOLF
        | t::ZOMBIE
        | t::ZOMBIE_VILLAGER
        | t::ZOMBIFIED_PIGLIN
        | t::TNT
        | t::FALLING_BLOCK
        | t::END_CRYSTAL
        | t::ENDER_DRAGON => 0.5,
        t::CAVE_SPIDER => 0.56,
        t::CREAKING => 0.6,
        t::CAMEL
        | t::CAMEL_HUSK
        | t::COW
        | t::DOLPHIN
        | t::GLOW_SQUID
        | t::GOAT
        | t::HOGLIN
        | t::IRON_GOLEM
        | t::LLAMA
        | t::MOOSHROOM
        | t::NAUTILUS
        | t::PIG
        | t::SHEEP
        | t::SQUID
        | t::TRADER_LLAMA
        | t::TURTLE
        | t::ZOGLIN
        | t::ZOMBIE_NAUTILUS => 0.7,
        t::DONKEY | t::HORSE | t::MULE | t::PHANTOM | t::SKELETON_HORSE | t::ZOMBIE_HORSE => 0.75,
        t::SPIDER => 0.8,
        t::PANDA | t::POLAR_BEAR | t::WARDEN => 0.9,
        t::WITHER => 1.0,
        t::RAVAGER | t::SNIFFER => 1.1,
        t::ELDER_GUARDIAN => 1.2,
        t::GHAST => 1.5,
        t::HAPPY_GHAST => 2.0,
        // GiantMobRenderer: 0.5 times its scale of 6.
        t::GIANT => 3.0,
        _ => match kind_spec(kind)?.family {
            Family::Boat => 0.8,
            Family::Cart => 0.7,
            _ => return None,
        },
    };
    Some((radius, 1.0))
}

/// `DisplayRenderer.getShadowRadius` and `DisplayRenderer.getShadowStrength`:
/// the display's radius and strength interpolated by `t`, the two fields of
/// its render state. `EntityRenderer.extractShadow` draws nothing at a radius
/// of 0 or less, and text, block and item displays all go through this renderer.
pub fn display_caster(
    pos: DVec3,
    from: &TextDisplayData,
    shown: &TextDisplayData,
    t: f32,
) -> Option<(DVec3, f32, f32)> {
    let d = shown.blend(from, t);
    (d.shadow_radius > 0.0).then_some((pos, d.shadow_radius, d.shadow_strength))
}

/// `EntityRenderer.extractShadow`'s gates: the radius clamped to
/// `MAX_SHADOW_RADIUS` (32) and the strength faded over 256 blocks squared
/// from the camera. None when either is 0 or less, so no shadow is drawn.
fn shadow_gates(radius: f32, strength: f32, dist_sq: f64) -> Option<(f32, f32)> {
    let radius = radius.min(32.0);
    if radius <= 0.0 {
        return None;
    }
    let pow = ((1.0 - dist_sq / 256.0) * f64::from(strength)) as f32;
    (pow > 0.0).then_some((radius, pow))
}

/// Whether a blob shadow can meet the view, independently of its caster's
/// model bounds. Keep the distance/strength gate before the frustum test: most
/// entities are too far away to cast a shadow at all.
pub fn in_view(
    view: &crate::gfx::JoinedFrusta,
    camera: DVec3,
    pos: DVec3,
    radius: f32,
    strength: f32,
) -> bool {
    in_view_from(view, camera, pos, pos, radius, strength)
}

/// [`in_view`] using `distance_pos` (vanilla `state.distanceToCameraSq` from uninterpolated
/// `entity.position()`) for the distance/strength gate and `pos` for shadow placement.
pub fn in_view_from(
    view: &crate::gfx::JoinedFrusta,
    camera: DVec3,
    pos: DVec3,
    distance_pos: DVec3,
    radius: f32,
    strength: f32,
) -> bool {
    let Some((radius, _)) = shadow_gates(radius, strength, distance_pos.distance_squared(camera))
    else {
        return false;
    };
    let (min, max) = bounds(camera, pos, radius);
    view.intersects(min, max)
}

/// Conservative camera-relative bounds of the shadow's quads, independent of
/// the caster's model bounds. The scan reaches at most `radius` below the feet;
/// include its bottom block too. Every quad is clipped to the horizontal square
/// and block tops above the feet are rejected by [`shadow`].
fn bounds(camera: DVec3, pos: DVec3, radius: f32) -> (glam::Vec3, glam::Vec3) {
    let r = f64::from(radius.clamp(0.0, 32.0));
    let min = DVec3::new(pos.x - r, (pos.y - r).floor() - 1.0, pos.z - r) - camera;
    let max = DVec3::new(pos.x + r, pos.y + 1e-6, pos.z + r) - camera;
    // Cover rounding when the camera-relative vertices are converted to f32.
    let margin = glam::Vec3::splat(1e-4);
    (min.as_vec3() - margin, max.as_vec3() + margin)
}

/// Shadow quads for an entity at `pos` (interpolated feet position).
#[allow(clippy::too_many_arguments)]
pub fn shadow(
    world: &World,
    facts: &BlockFacts,
    collision_bounds: &impl Fn(
        sunrise_world::registry::BlockStateId,
    ) -> Option<sunrise_core::geometry::Aabb>,
    sprite: Rect,
    camera: DVec3,
    pos: DVec3,
    radius: f32,
    strength: f32,
    ambient_light: f32,
    sky_darken: i32,
    out: &mut Vec<Vertex>,
) {
    shadow_from(
        world,
        facts,
        collision_bounds,
        sprite,
        camera,
        pos,
        pos,
        DVec3::ZERO,
        radius,
        strength,
        ambient_light,
        sky_darken,
        out,
    );
}

/// [`shadow`] fading from `distance_pos` (`state.distanceToCameraSq`), covering blocks under `pos`, with quads moved by the renderer's `offset`.
#[allow(clippy::too_many_arguments)]
pub fn shadow_from(
    world: &World,
    facts: &BlockFacts,
    collision_bounds: &impl Fn(
        sunrise_world::registry::BlockStateId,
    ) -> Option<sunrise_core::geometry::Aabb>,
    sprite: Rect,
    camera: DVec3,
    pos: DVec3,
    distance_pos: DVec3,
    offset: DVec3,
    radius: f32,
    strength: f32,
    ambient_light: f32,
    sky_darken: i32,
    out: &mut Vec<Vertex>,
) {
    let Some((radius, pow)) = shadow_gates(radius, strength, distance_pos.distance_squared(camera))
    else {
        return;
    };
    let r = f64::from(radius);
    let (x0, x1) = ((pos.x - r).floor() as i32, (pos.x + r).floor() as i32);
    let (z0, z1) = ((pos.z - r).floor() as i32, (pos.z + r).floor() as i32);
    let depth = (pow / 0.5 - 1.0).min(radius);
    let (y0, y1) = (
        (pos.y - f64::from(depth)).floor() as i32,
        pos.y.floor() as i32,
    );
    for z in z0..=z1 {
        for x in x0..=x1 {
            for y in y0..=y1.saturating_add(1) {
                let state = world.block(x, y - 1, z);
                let below = facts.get(state);
                if below.render_shape == crate::blocks::RenderShape::Invisible {
                    continue;
                }
                // extractShadowPiece: only a block whose collision shape is a full
                // block takes a shadow (hoppers, cauldrons, slabs, farmland... take none).
                if !below.full_collision {
                    continue;
                }
                let Some(bounds) = collision_bounds(state) else {
                    continue;
                };
                let top = f64::from(y - 1) + bounds.max_position().y;
                if top > pos.y + 1e-6 {
                    continue;
                }
                let packed = world.light(x, y, z);
                let raw = (i32::from(packed >> 4) - sky_darken).max(i32::from(packed & 15));
                if raw <= 3 {
                    continue;
                }
                let power_at_depth = pow - (pos.y - top) as f32 * 0.5;
                let alpha = (power_at_depth
                    * 0.5
                    * crate::screen_effects::lightmap_brightness(ambient_light, raw as u8))
                .clamp(0.0, 1.0);
                // The block top, clipped to the shadow square so the UVs stay inside the sprite.
                let (bx0, bx1) = (
                    (f64::from(x) + bounds.min_position().x).max(pos.x - r),
                    (f64::from(x) + bounds.max_position().x).min(pos.x + r),
                );
                let (bz0, bz1) = (
                    (f64::from(z) + bounds.min_position().z).max(pos.z - r),
                    (f64::from(z) + bounds.max_position().z).min(pos.z + r),
                );
                if bx1 <= bx0 || bz1 <= bz0 {
                    continue;
                }
                let u = |wx: f64| (-((wx - pos.x) as f32) / 2.0 / radius + 0.5).clamp(0.0, 1.0);
                let v = |wz: f64| (-((wz - pos.z) as f32) / 2.0 / radius + 0.5).clamp(0.0, 1.0);
                let a = (alpha * 255.0) as u32;
                let color = a << 24 | 0x00FF_FFFF;
                // ShadowFeatureRenderer: relativeY + shapeBelow.minY, the block top
                // itself. A model's feet sit 0.001 above it (LivingEntityRenderer's
                // translate(0, -1.501, 0)), so a lifted shadow fights with them.
                for (wx, wz) in [(bx0, bz0), (bx0, bz1), (bx1, bz1), (bx1, bz0)] {
                    let p = DVec3::new(wx, top, wz) + offset - camera;
                    out.push(Vertex {
                        normal: [0; 4],
                        pos: p.as_vec3().to_array(),
                        uv: [
                            sprite.u0 + (sprite.u1 - sprite.u0) * u(wx),
                            sprite.v0 + (sprite.v1 - sprite.v0) * v(wz),
                        ],
                        layer: crate::gfx::SHADOW_OVERLAY,
                        color,
                        light: 240 | 240 << 8,

                        glint_uv: [0.0, 0.0],
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn culling_bounds_contain_the_generated_shadow_quads() {
        use crate::chunk::Chunk;
        use std::{path::PathBuf, sync::Arc};
        use sunrise_core::geometry::{Aabb, Vec3};
        use sunrise_world::level::data;
        let root = std::env::var_os("SUNRISE_RESOURCES")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../../.local/sunrise-client")
                    .join(sunrise_core::VANILLA_VERSION)
            });
        if !root.join("gameplay-facts.json").exists() {
            eprintln!(
                "skipping resource-backed shadow bounds check: {}",
                root.display()
            );
            return;
        }
        let registry = data::load_registry(&root).unwrap();
        let facts = BlockFacts::load(&root, &registry).unwrap();
        let stone = registry.default_state("minecraft:stone").unwrap();
        let mut world = World::new(facts.air, 0);
        world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        for x in 0..16 {
            for z in 0..16 {
                // Steps exercise shadows projected below the caster's model box.
                world.set(x, 60 + x / 4, z, stone).unwrap();
            }
        }
        let sprite = Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            w: 16,
            h: 16,
        };
        let mut checked = 0;
        for pos in [
            DVec3::new(8.0, 64.0, 8.0),
            DVec3::new(8.5, 64.001, 8.5),
            DVec3::new(8.99999, 64.8, 8.99999),
        ] {
            for radius in [0.15, 0.7, 3.0, 32.0, 64.0] {
                for strength in [0.75, 1.0, 20.0] {
                    let camera = pos + DVec3::new(-5.25, 2.0, 4.75);
                    let mut vertices = Vec::new();
                    shadow(
                        &world,
                        &facts,
                        &|_| Some(Aabb::new(Vec3::ZERO, Vec3::new(1.0, 1.0, 1.0))),
                        sprite,
                        camera,
                        pos,
                        radius,
                        strength,
                        0.0,
                        0,
                        &mut vertices,
                    );
                    let (min, max) = bounds(camera, pos, radius);
                    for vertex in vertices {
                        let p = glam::Vec3::from_array(vertex.pos);
                        assert!(
                            p.cmpge(min).all() && p.cmple(max).all(),
                            "{p:?}: {min:?}..{max:?}"
                        );
                        checked += 1;
                    }
                }
            }
        }
        assert!(
            checked > 1000,
            "exercise actual shadow geometry, including large radii"
        );
    }

    #[test]
    fn shadows_lie_on_the_block_top_under_model_feet() {
        use crate::chunk::Chunk;
        use std::{path::PathBuf, sync::Arc};
        use sunrise_world::level::data;
        let root = std::env::var_os("SUNRISE_RESOURCES")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../../.local/sunrise-client")
                    .join(sunrise_core::VANILLA_VERSION)
            });
        if !root.join("gameplay-facts.json").exists() {
            eprintln!("skipping resource-backed shadow check: {}", root.display());
            return;
        }
        let registry = data::load_registry(&root).unwrap();
        let facts = BlockFacts::load(&root, &registry).unwrap();
        let stone = registry.default_state("minecraft:stone").unwrap();
        let mut world = World::new(facts.air, 0);
        world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        for x in 0..16 {
            for z in 0..16 {
                world.set(x, 63, z, stone).unwrap();
            }
        }
        let (camera, pos) = (DVec3::new(8.5, 66.0, 4.0), DVec3::new(8.5, 64.0, 8.5));
        let mut out = Vec::new();
        let sprite = Rect {
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            w: 16,
            h: 16,
        };
        shadow(
            &world,
            &facts,
            &|_| {
                Some(sunrise_core::geometry::Aabb::new(
                    sunrise_core::geometry::Vec3::ZERO,
                    sunrise_core::geometry::Vec3::new(1.0, 1.0, 1.0),
                ))
            },
            sprite,
            camera,
            pos,
            0.3,
            1.0,
            0.0,
            0,
            &mut out,
        );
        assert_eq!(out.len(), 4);
        let feet = (pos.y + (1.501 - 24.0 / 16.0) - camera.y) as f32;
        for v in &out {
            assert_eq!(v.pos[1], (pos.y - camera.y) as f32);
            assert!(v.pos[1] < feet);
        }
        let [v0, v1, v2] = [out[0].pos, out[1].pos, out[2].pos].map(glam::Vec3::from);
        assert!(
            (v1 - v0).cross(v2 - v0).y > 0.0,
            "shadow quad winds upward (+Y) so back-face culling hides it from below"
        );
        // Blocks whose collision top is not a flat full block take no shadow
        // (vanilla's isCollisionShapeFullBlock gate), even when their collision
        // bounds reach y=1 like a hopper's rim.
        for name in [
            "minecraft:hopper",
            "minecraft:cauldron",
            "minecraft:composter",
            "minecraft:farmland",
            "minecraft:oak_slab",
            "minecraft:soul_sand",
            "minecraft:snow",
            "minecraft:chest",
            "minecraft:oak_fence",
            "minecraft:oak_stairs",
        ] {
            let state = registry.default_state(name).unwrap();
            assert!(!facts.get(state).full_collision, "{name}");
            world.set(8, 63, 8, state).unwrap();
            out.clear();
            shadow(
                &world,
                &facts,
                &|_| {
                    Some(sunrise_core::geometry::Aabb::new(
                        sunrise_core::geometry::Vec3::ZERO,
                        sunrise_core::geometry::Vec3::new(1.0, 1.0, 1.0),
                    ))
                },
                sprite,
                camera,
                DVec3::new(8.5, 64.0, 8.5),
                0.3,
                1.0,
                0.0,
                0,
                &mut out,
            );
            assert!(out.is_empty(), "{name} took a shadow");
        }
    }

    #[test]
    fn vanilla_radii() {
        assert_eq!(renderer_shadow(t::ZOMBIE), Some((0.5, 1.0)));
        assert_eq!(renderer_shadow(t::ITEM), Some((0.15, 0.75)));
        assert_eq!(renderer_shadow(t::EXPERIENCE_ORB), Some((0.15, 0.75)));
        assert_eq!(renderer_shadow(t::SPIDER), Some((0.8, 1.0)));
        assert_eq!(renderer_shadow(t::BAMBOO_CHEST_RAFT), Some((0.8, 1.0)));
        assert_eq!(renderer_shadow(t::HOPPER_MINECART), Some((0.7, 1.0)));
        assert_eq!(renderer_shadow(t::SHULKER), None);
        assert_eq!(renderer_shadow(t::ARMOR_STAND), None);
        assert_eq!(renderer_shadow(t::ARROW), None);
    }
    /// `DisplayRenderer` behind `EntityRenderer.extractShadow`: a radius above 0, clamped to 32, strength faded by distance.
    #[test]
    fn displays_cast_a_gated_shadow() {
        let pos = DVec3::new(4.0, 64.0, 4.0);
        let empty = TextDisplayData::default();
        assert_eq!(display_caster(pos, &empty, &empty, 0.5), None);
        let shown = TextDisplayData {
            shadow_radius: 40.0,
            shadow_strength: 0.5,
            ..TextDisplayData::default()
        };
        // Halfway from the default (no radius, full strength).
        assert_eq!(
            display_caster(pos, &empty, &shown, 0.5),
            Some((pos, 20.0, 0.75))
        );
        let (_, radius, strength) = display_caster(pos, &empty, &shown, 1.0).unwrap();
        assert_eq!((radius, strength), (40.0, 0.5));
        // Math.min(radius, 32) and (1 - distanceSq / 256) * strength.
        assert_eq!(shadow_gates(radius, strength, 64.0), Some((32.0, 0.375)));
        assert_eq!(shadow_gates(radius, strength, 256.0), None);
        assert_eq!(shadow_gates(radius, 0.0, 0.0), None);
    }
}

#[cfg(test)]
mod content_shadow_tests {
    use super::*;

    #[test]
    fn content_renderer_shadows_inherit_and_override_their_template() {
        let row = |template: &str, radius: Option<f32>, strength: Option<f32>| {
            let mut row = serde_json::json!({"template": template});
            if let Some(v) = radius {
                row["shadow_radius"] = v.into();
            }
            if let Some(v) = strength {
                row["shadow_strength"] = v.into();
            }
            content_shadow(&row)
        };
        assert_eq!(
            row("minecraft:zombie", Some(0.2), Some(0.6)),
            Some((0.2, 0.6))
        );
        assert_eq!(row("minecraft:ghast", None, None), Some((1.5, 1.0)));
        assert_eq!(row("ghast", None, Some(0.5)), Some((1.5, 0.5)));
        assert_eq!(row("minecraft:shulker", None, None), Some((0.0, 1.0)));
        assert_eq!(row("minecraft:no_such_entity", Some(0.4), None), None);
        assert_eq!(content_shadow(&serde_json::json!({})), None);
    }
}
