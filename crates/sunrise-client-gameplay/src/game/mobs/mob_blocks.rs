//! Blocks mobs carry: block items in a hand (`ItemInHandLayer`) and the
//! block state an enderman holds (`CarriedBlockLayer`). Also the block
//! models mobs wear (`SnowGolemHeadLayer`, `MushroomCowMushroomLayer`).
use crate::game::client_side::replicas::OwnedPose;
use crate::game::{ClientGame, stock_layer_mask::StockLayerMask};
use mod_api::{Hand, StockLayer};
use std::borrow::Cow;
use sunrise_client::{
    item_render::ItemRenderState, mesher::Vertex, mobs::render, particles::ELDER_GUARDIAN_LIFETIME,
};
use sunrise_core::geometry::trig::Mth as _;
use sunrise_gameplay_common::game::item_abilities::{ItemAbilitiesGameExt1 as _, ability};
use sunrise_items::items::ItemStack;
use sunrise_sim::mobs::{Mob, MobRides as _, MobSyncedRef, OldLiving, Species};
use sunrise_sim::store::base::EntityBase;

#[derive(Clone, Copy)]
pub(in crate::game) struct MobView {
    pub camera: glam::DVec3,
    pub alpha: f64,
    pub light: u32,
}

// `FishingRodCast`: the main hand takes precedence when both hold rods.
fn fishing_cast_item(
    player_id: u32,
    hook_owners: impl Iterator<Item = u32>,
    main_hand_rod: bool,
    off_hand: bool,
) -> bool {
    hook_owners.into_iter().any(|owner| owner == player_id) && main_hand_rod != off_hand
}

/// `CarriedBlockLayer.submit`: block models use coordinates in [0, 1].
fn carried_block_matrix(base: glam::Mat4) -> glam::Mat4 {
    base * glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.6875, -0.75))
        * glam::Mat4::from_rotation_x(20.0f32.to_radians())
        * glam::Mat4::from_rotation_y(45.0f32.to_radians())
        * glam::Mat4::from_translation(glam::Vec3::new(0.25, 0.1875, 0.25))
        * glam::Mat4::from_scale(glam::Vec3::new(-0.5, -0.5, 0.5))
        * glam::Mat4::from_rotation_y(90.0f32.to_radians())
}

fn block_transform(base: glam::Mat4, baby: bool) -> glam::Mat4 {
    base * glam::Mat4::from_scale(glam::Vec3::new(1.0, -1.0, -1.0))
        * glam::Mat4::from_scale(glam::Vec3::splat(if baby { 0.5 } else { 1.0 }))
        * glam::Mat4::from_translation(glam::Vec3::new(-0.5, -0.518, -0.5))
}

/// The swallowed block's overlay: the fuse's white flash, else the hurt red. A display copy
/// (`no_overlay`, read only once there is a flash) takes `NO_OVERLAY`.
fn swallowed_block_overlay(
    fuse_ticks: i32,
    alpha: f32,
    hurt: bool,
    no_overlay: impl FnOnce() -> bool,
) -> u32 {
    let overlay = block_overlay(fuse_ticks, alpha, hurt);
    if overlay != 0 && no_overlay() {
        0
    } else {
        overlay
    }
}

fn block_overlay(fuse_ticks: i32, alpha: f32, hurt: bool) -> u32 {
    let fuse = if fuse_ticks >= 0 {
        fuse_ticks as f32 - alpha + 1.0
    } else {
        0.0
    };
    if fuse > 0.0 && (fuse / 5.0) as i32 % 2 == 0 {
        sunrise_client::overlay::living(1.0, false)
    } else {
        sunrise_client::overlay::living(0.0, hurt)
    }
}

fn block_light(light: u32, emission: u8) -> u32 {
    let block = (light >> 8 & 0xFF).max(u32::from(emission) * 16);
    (light & 0xFF) | block << 8
}

/// Drops the quads of `out[first..]` that face away from the eye, which is the origin of
/// camera-relative vertices, as a pipeline that culls back faces does. A quad's front is
/// the side its winding faces, `(v1 - v0) x (v2 - v0)` (`FaceBakery.calculateFacing`), not
/// the baked `facing` in `Vertex::normal`: that is the nearest axis, 45 degrees off for a
/// cross model's planes, and would keep the wrong one of a coplanar pair from some angles.
fn cull_back_quads(out: &mut Vec<Vertex>, first: usize) {
    let mut kept = first;
    for quad in (first..out.len()).step_by(4) {
        let [a, b, c] = [0, 1, 2].map(|k| glam::Vec3::from_array(out[quad + k].pos));
        // The eye is at the origin: the front is seen when `front . (eye - a) > 0`.
        if (b - a).cross(c - a).dot(a) < 0.0 {
            out.copy_within(quad..quad + 4, kept);
            kept += 4;
        }
    }
    out.truncate(kept);
}

/// Root poses a mob's equipment layers submit under: four mirror poses for an invisible
/// in-world illusioner (matching `IllusionerRenderer.submit`), otherwise the single entity pose.
fn layer_origins(
    mob: &Mob,
    base: &EntityBase,
    old: OldLiving,
    synced: MobSyncedRef<'_>,
    alpha: f32,
    camera: glam::DVec3,
    offset: glam::DVec3,
    in_world: bool,
) -> ([glam::Mat4; sunrise_sim::mobs::illusioner::COPIES], usize) {
    if in_world && mob.species() == Species::Illusioner && synced.invisible() {
        (
            render::illusioner_mirror_origins(mob, base, old, alpha, camera, offset),
            sunrise_sim::mobs::illusioner::COPIES,
        )
    } else {
        let mut origins = [glam::Mat4::IDENTITY; sunrise_sim::mobs::illusioner::COPIES];
        origins[0] = render::origin_transform(base, old, alpha, camera, offset);
        (origins, 1)
    }
}

/// `CustomHeadLayer.translateToHead` and the banner's `head` display.
fn banner_matrix(head: glam::Mat4) -> glam::Mat4 {
    head * glam::Mat4::from_translation(glam::Vec3::new(0.0, -0.25, 0.0))
        * glam::Mat4::from_rotation_y(std::f32::consts::PI)
        * glam::Mat4::from_scale(glam::Vec3::new(0.625, -0.625, -0.625))
        * glam::Mat4::from_translation(glam::Vec3::new(0.0, 1.0, 7.0 / 16.0))
        * glam::Mat4::from_rotation_y(std::f32::consts::PI)
        * glam::Mat4::from_scale(glam::Vec3::splat(1.5))
        * glam::Mat4::from_translation(glam::Vec3::new(0.0, -0.5, 0.0))
        * glam::Mat4::from_scale(glam::Vec3::new(2.0 / 3.0, -2.0 / 3.0, -2.0 / 3.0))
}

/// `BlockDecorationLayer.submit` and `CopperGolemModel.applyBlockOnAntennaTransform`, then the
/// block model's own display transformation, which `BlockModelRenderState.submitModel` post-multiplies.
fn antenna_block_matrix(head: glam::Mat4, flowerbed_shift: bool) -> glam::Mat4 {
    // UNIT_CUBE_BOTTOM_CENTER_TO_ANTENNA_CENTER: translation(-0.5, 0, -0.5)
    // then rotateAround(Z 180, 0.5, 0.5, 0.5), which JOML post-multiplies.
    let unit = glam::Mat4::from_translation(glam::Vec3::new(-0.5, 0.0, -0.5))
        * glam::Mat4::from_translation(glam::Vec3::splat(0.5))
        * glam::Mat4::from_rotation_z(180.0f32.to_radians())
        * glam::Mat4::from_translation(glam::Vec3::splat(-0.5));
    let t = head * glam::Mat4::from_translation(glam::Vec3::new(0.0, -1.75, 0.0)) * unit;
    if flowerbed_shift {
        // `BuiltInBlockModels.createFlowerBedModel`'s Transformation(0.25, 0, 0.25).
        t * glam::Mat4::from_translation(glam::Vec3::new(0.25, 0.0, 0.25))
    } else {
        t
    }
}

impl ClientGame<'_> {
    /// `ElderGuardianParticleGroup`: the ghostly elder guardian that swings
    /// up in front of the camera while the curse is laid, fading in and out.
    pub(in crate::game) fn elder_apparition_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        alpha: f64,
        out: &mut Vec<Vertex>,
    ) {
        for &left in self.client.particles.0.elder_guardians() {
            self.elder_guardian_geometry(lp, left, alpha, out);
        }
    }

    fn elder_guardian_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        left: i32,
        alpha: f64,
        out: &mut Vec<Vertex>,
    ) {
        let Some(model) = self
            .client_res()
            .client_mob_models()
            .model("minecraft:elder_guardian")
        else {
            return;
        };
        let Some(r) = self
            .client
            .gui
            .atlas
            .sprites
            .get("entity/guardian_elder")
            .copied()
        else {
            return;
        };
        let age = (ELDER_GUARDIAN_LIFETIME - left) as f32 + alpha as f32;
        let t = age / ELDER_GUARDIAN_LIFETIME as f32;
        let fade = 0.05 + 0.5 * (t * std::f32::consts::PI).sin();
        let color = (((fade * 255.0) as u32) << 24) | 0x00FF_FFFF;
        let (yaw, pitch) = (
            lp.common.pl.yaw.to_radians(),
            lp.common.pl.pitch.to_radians(),
        );
        let forward = glam::Vec3::new(
            -yaw.sin() * pitch.cos(),
            -pitch.sin(),
            yaw.cos() * pitch.cos(),
        );
        let right = forward.cross(glam::Vec3::Y).normalize_or_zero();
        let up = right.cross(forward).normalize_or_zero();
        // The camera's rotation: local +x right, +y up, +z behind.
        let camera = glam::Mat4::from_cols(
            right.extend(0.0),
            up.extend(0.0),
            (-forward).extend(0.0),
            glam::Vec4::W,
        );
        let k = 0.425_531_92;
        let m = camera
            * glam::Mat4::from_rotation_x((60.0 - 150.0 * t).to_radians())
            * glam::Mat4::from_scale(glam::Vec3::new(k, -k, -k))
            * glam::Mat4::from_translation(glam::Vec3::new(0.0, -0.56, 3.5));
        let poses = sunrise_sim::mobs::anim::Poses::new(model);
        self.mark_entity(out.len(), "minecraft:elder_guardian");
        render::draw(
            model,
            m,
            &poses,
            [r.u0, r.v0, r.u1, r.v1],
            color,
            240 | 240 << 8,
            0,
            out,
        );
    }
    /// The ominous banner a raid captain wears on its head: the banner model
    /// with its eight pattern layers (`CustomHeadLayer`).
    pub(super) fn captain_banner_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        wire: u32,
        mob: &Mob,
        base: &EntityBase,
        synced: MobSyncedRef<'_>,
        camera: glam::DVec3,
        alpha: f64,
        light: u32,
        out: &mut Vec<Vertex>,
    ) {
        use sunrise_sim::mobs::anim::Poses;
        if !sunrise_sim::mobs::raider::is_captain(mob) {
            return;
        }
        let Some((pole, flag)) = &self.client.entity_models.banner else {
            return;
        };
        let Some(old) = self.client.replicas.old_living(base.key()) else {
            return;
        };
        let offset = self.mob_render_offset(mob, base, alpha as f32);
        let (origins, origin_count) =
            layer_origins(mob, base, old, synced, alpha as f32, camera, offset, true);
        let mut heads = [glam::Mat4::IDENTITY; sunrise_sim::mobs::illusioner::COPIES];
        let head_count = render::part_transforms_at(
            mob,
            base,
            old,
            synced,
            alpha as f32,
            &origins[..origin_count],
            &crate::game::client_side::ClientAtRef { g: self, lp },
            "head",
            &mut heads,
        );
        if head_count == 0 {
            return;
        }
        let atlas = &self.client.gui.atlas;
        let uv = |name: &str| atlas.sprites.get(name).map(|r| [r.u0, r.v0, r.u1, r.v1]);
        // BannerRenderer: the flag sways with a per-banner phase.
        let phase = (((u64::from(wire) * 7 + u64::from(base.tick_count)) % 100) as f32
            + alpha as f32)
            / 100.0;
        let mut flag_poses = Poses::new(flag);
        flag_poses.xrot(
            "flag",
            (-0.0125 + 0.01 * (2.0 * std::f32::consts::PI * phase).mcos()) * std::f32::consts::PI,
        );
        let still = Poses::new(pole);
        let white = 0xFFFF_FFFF;
        let base_uv = uv("entity/banner/banner_base");
        let mut resolved_layers = [None; 1 + sunrise_items::item_data::OMINOUS_LAYERS.len()];
        for (slot, (pattern, dye)) in resolved_layers
            .iter_mut()
            .zip(std::iter::once(("base", "white")).chain(sunrise_items::item_data::OMINOUS_LAYERS))
        {
            *slot = uv(&format!("entity/banner/{pattern}")).map(|r| {
                let index = render::DYE_NAMES
                    .iter()
                    .position(|n| *n == dye)
                    .unwrap_or(0);
                (r, render::abgr(render::dye(index)))
            });
        }
        for &head in &heads[..head_count] {
            let m = banner_matrix(head);
            if let Some(r) = base_uv {
                render::draw(pole, m, &still, r, white, light, 0, out);
                render::draw(flag, m, &flag_poses, r, white, light, 0, out);
            }
            for &(r, color) in resolved_layers.iter().flatten() {
                render::draw(flag, m, &flag_poses, r, color, light, 0, out);
            }
        }
    }
    /// `BlockModelRenderState.submit` of a block state's baked model, as every block layer of
    /// a mob draws it (`CarriedBlockLayer`, `MushroomCowMushroomLayer`, `SnowGolemHeadLayer`,
    /// `IronGolemFlowerLayer`, `BlockDecorationLayer`): lit, through
    /// `Sheets.cutoutBlockItemSheet` or `translucentBlockItemSheet`, whose `ITEM_CUTOUT` and
    /// `ITEM_TRANSLUCENT` pipelines cull back faces. Without the cull both coplanar sides of
    /// a cross model (a flower, a mushroom) are drawn and flicker as the mob moves. `CULL_BACK`
    /// would drop them too, but it turns off the normal lighting this model needs.
    fn block_layer_vertices(
        &self,
        state: sunrise_world::registry::BlockStateId,
        seed: i64,
        t: glam::Mat4,
        light: u32,
        out: &mut Vec<Vertex>,
    ) {
        let first = out.len();
        self.block_model_vertices(state, seed, t, light, true, out);
        cull_back_quads(out, first);
    }
    /// Whether `mob` (replica `wire`) is the local player's avatar.
    fn is_local_avatar(&self, wire: u32, mob: &Mob) -> bool {
        self.client
            .player_model
            .as_ref()
            .is_some_and(|p| p.kind.id == mob.kind.id)
            && self
                .client
                .replicas
                .local_id()
                .is_some_and(|id| id.wire.get() == wire)
    }
    /// The blocks one mob holds or carries.
    pub(in crate::game::client_side) fn mob_block_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        wire: u32,
        pose: &OwnedPose,
        mob: &Mob,
        base: &EntityBase,
        synced: MobSyncedRef<'_>,
        view: MobView,
        hidden_layers: StockLayerMask,
        skin: Option<&mut super::creatures::Skinned>,
        out: &mut Vec<Vertex>,
    ) {
        let Some(old) = self.client.replicas.old_living(base.key()) else {
            return;
        };
        let offset = self.mob_render_offset(mob, base, view.alpha as f32);
        self.mob_block_geometry_at(
            lp,
            wire,
            pose,
            mob,
            base,
            synced,
            old,
            offset,
            view,
            hidden_layers,
            skin,
            out,
        );
    }
    pub(in crate::game::client_side) fn mob_block_geometry_at(
        &self,
        lp: &crate::game::ClientTurn,
        wire: u32,
        pose: &OwnedPose,
        mob: &Mob,
        base: &EntityBase,
        synced: MobSyncedRef<'_>,
        old: OldLiving,
        offset: glam::DVec3,
        view: MobView,
        hidden_layers: StockLayerMask,
        skin: Option<&mut super::creatures::Skinned>,
        out: &mut Vec<Vertex>,
    ) {
        let MobView {
            camera,
            alpha,
            light,
        } = view;
        let draw_head = !hidden_layers.contains(StockLayer::CustomHead);
        if draw_head {
            self.captain_banner_geometry(lp, wire, mob, base, synced, camera, alpha, light, out);
        }
        self.held_item_geometry(
            lp,
            wire,
            pose,
            mob,
            base,
            old,
            synced,
            view,
            offset,
            true,
            hidden_layers,
            skin,
            out,
        );
        self.worn_block_geometry(
            lp,
            mob,
            base,
            synced,
            old,
            offset,
            camera,
            alpha,
            light,
            hidden_layers,
            out,
        );
        if draw_head {
            self.head_item_geometry(
                lp, wire, pose, mob, base, old, synced, camera, offset, alpha, light, true, out,
            );
        }
        self.golem_flower_geometry(lp, mob, base, synced, old, camera, alpha, light, out);
        self.antenna_block_geometry(lp, mob, base, synced, old, camera, alpha, light, out);
        if mob.species() == Species::Enderman
            && let Some(state) = synced
                .species()
                .and_then(|s| s.carried())
                .flatten()
                .map(|s| sunrise_world::registry::BlockStateId(s.0 as u32))
        {
            // CarriedBlockLayer: OverlayTexture.NO_OVERLAY, never the hurt tint;
            // the block's baked model (seed 42) on the unit cube, not centred.
            let riding = self.mob_riding(base.id.get());
            let root = render::base_transform(
                mob,
                base,
                old,
                synced,
                riding,
                alpha as f32,
                camera,
                offset,
            );
            let t = carried_block_matrix(root);
            // Preserve cross models (flowers, fungi) and state properties (facing).
            self.block_layer_vertices(state, 42, t, light, out);
        }
    }
    /// `BlockDecorationLayer.submit`: the block item in a copper golem's
    /// antenna slot (a flower, or any block item), drawn at the antenna by
    /// `CopperGolemModel.applyBlockOnAntennaTransform` with `NO_OVERLAY`. Only
    /// the block's default state with the item's `block_state` component
    /// applied (`BlockItemStateProperties.apply`).
    fn antenna_block_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        mob: &Mob,
        base: &EntityBase,
        synced: MobSyncedRef<'_>,
        old: OldLiving,
        camera: glam::DVec3,
        alpha: f64,
        light: u32,
        out: &mut Vec<Vertex>,
    ) {
        if mob.species() != Species::CopperGolem || synced.invisible() {
            return;
        }
        let Some(stack) = mob.saddle_item() else {
            return;
        };
        let Some(mut state) = self.common.pack.assets.registry.default_state(&stack.item) else {
            return;
        };
        // CopperGolemRenderer.extractRenderState: blockItemState.apply, one
        // property at a time; a property the block lacks or a value it
        // cannot take leaves the state as it was.
        if let Some(sunrise_core::nbt::Tag::Compound(saved)) =
            stack.data().and_then(|d| d.other("minecraft:block_state"))
        {
            for (k, v) in saved.iter() {
                let sunrise_core::nbt::Tag::String(v) = v else {
                    continue;
                };
                let (k, v) = (k.to_string_lossy(), v.to_string_lossy());
                let has = self
                    .common
                    .pack
                    .assets
                    .registry
                    .state(state)
                    .is_some_and(|s| s.properties.contains_key(&*k));
                if has && let Some(next) = self.common.with_props(state, &[(&*k, &*v)]) {
                    state = next;
                }
            }
        }
        let Some(head) = render::part_transform(
            mob,
            base,
            old,
            synced,
            alpha as f32,
            camera,
            &crate::game::client_side::ClientAtRef { g: self, lp },
            "head",
        ) else {
            return;
        };
        // Only wildflowers and pink petals carry the flowerbed display shift.
        let flowerbeds = matches!(
            &*stack.item,
            "minecraft:wildflowers" | "minecraft:pink_petals"
        );
        let t = antenna_block_matrix(head, flowerbeds);
        self.block_layer_vertices(state, 42, t, light, out);
    }
    /// The swallowed block replaces the opaque core and precedes the shell.
    pub(in crate::game) fn sulfur_cube_body_geometry(
        &self,
        mob: &Mob,
        _synced: MobSyncedRef<'_>,
        alpha: f32,
        base: glam::Mat4,
        light: u32,
        out: &mut Vec<Vertex>,
    ) {
        let Some(item) = mob.extra.body_id() else {
            return;
        };
        if sunrise_gameplay_common::game::armor_stands_common::skull_kind(
            &self.client.client_pack.item_renderer.models,
            item,
        )
        .is_some()
        {
            return;
        }
        let Some(state) = self.items().get(item).and_then(|item| item.block) else {
            return;
        };
        let start = out.len();
        self.block_model_vertices(
            state,
            42,
            block_transform(base, mob.is_baby()),
            block_light(light, self.common.res.facts().get(state).emission),
            true,
            out,
        );
        let overlay = swallowed_block_overlay(
            sunrise_sim::mobs::sulfur_cube::fuse(mob),
            alpha,
            render::red_overlay(mob),
            || mob.extra.no_overlay,
        );
        if overlay != 0 {
            for vertex in &mut out[start..] {
                vertex.layer = overlay;
            }
        }
    }
    /// `IronGolemFlowerLayer`: the poppy in the right arm while the golem
    /// offers it (`getOfferFlowerTick() > 0`), drawn with `NO_OVERLAY`.
    fn golem_flower_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        mob: &Mob,
        base: &EntityBase,
        synced: MobSyncedRef<'_>,
        old: OldLiving,
        camera: glam::DVec3,
        alpha: f64,
        light: u32,
        out: &mut Vec<Vertex>,
    ) {
        use glam::{Mat4, Vec3};
        if mob.species() != Species::IronGolem || mob.extra.counter <= 0 || synced.invisible() {
            return;
        }
        let Some(state) = self
            .common
            .pack
            .assets
            .registry
            .default_state("minecraft:poppy")
        else {
            return;
        };
        let Some(arm) = render::part_transform(
            mob,
            base,
            old,
            synced,
            alpha as f32,
            camera,
            &crate::game::client_side::ClientAtRef { g: self, lp },
            "right_arm",
        ) else {
            return;
        };
        let t = arm
            * Mat4::from_translation(Vec3::new(-1.1875, 1.0625, -0.9375))
            * Mat4::from_translation(Vec3::splat(0.5))
            * Mat4::from_scale(Vec3::splat(0.5))
            * Mat4::from_rotation_x((-90.0f32).to_radians())
            * Mat4::from_translation(Vec3::splat(-0.5));
        self.block_layer_vertices(state, 42, t, light, out);
    }

    /// `SnowGolemHeadLayer`: the carved pumpkin on a snow golem's head, as a baked block model.
    pub(super) fn snow_golem_head_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        mob: &Mob,
        base: &EntityBase,
        synced: MobSyncedRef<'_>,
        old: OldLiving,
        camera: glam::DVec3,
        alpha: f64,
        light: u32,
        out: &mut Vec<Vertex>,
    ) {
        use glam::{Mat4, Vec3};
        if mob.species() != Species::SnowGolem
            || synced.species().and_then(|s| s.sheared()).unwrap_or(false)
            || synced.invisible()
        {
            return;
        }
        let Some(state) = self
            .pack
            .assets
            .registry
            .default_state("minecraft:carved_pumpkin")
        else {
            return;
        };
        let Some(head) = render::part_transform(
            mob,
            base,
            old,
            synced,
            alpha as f32,
            camera,
            &crate::game::client_side::ClientAtRef { g: self, lp },
            "head",
        ) else {
            return;
        };
        let t = head
            * Mat4::from_translation(Vec3::new(0.0, -0.34375, 0.0))
            * Mat4::from_rotation_y(180.0f32.to_radians())
            * Mat4::from_scale(Vec3::new(0.625, -0.625, -0.625))
            * Mat4::from_translation(Vec3::splat(-0.5));
        // The hurt tint reaches these blocks as it does the body (`hasRedOverlay`).
        let overlay = sunrise_client::overlay::living(0.0, render::red_overlay(mob));
        let start = out.len();
        self.block_layer_vertices(state, 0, t, light, out);
        for vertex in &mut out[start..] {
            vertex.layer = overlay;
        }
    }
    /// `SnowGolemHeadLayer` and `MushroomCowMushroomLayer`: the carved pumpkin
    /// on a snow golem's head, and the mushrooms on an adult mooshroom's back
    /// and head, as baked block models.
    fn worn_block_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        mob: &Mob,
        base: &EntityBase,
        synced: MobSyncedRef<'_>,
        old: OldLiving,
        offset: glam::DVec3,
        camera: glam::DVec3,
        alpha: f64,
        light: u32,
        hidden_layers: StockLayerMask,
        out: &mut Vec<Vertex>,
    ) {
        use glam::{Mat4, Vec3};
        match mob.species() {
            Species::SnowGolem => {
                if !hidden_layers.contains(StockLayer::SnowGolemHead) {
                    self.snow_golem_head_geometry(
                        lp, mob, base, synced, old, camera, alpha, light, out,
                    );
                }
                return;
            }
            Species::Mooshroom if !mob.is_baby() && !synced.invisible() => {}
            _ => return,
        }
        let registry = &self.common.pack.assets.registry;
        let block = if mob.extra.variant == 1 {
            "minecraft:brown_mushroom"
        } else {
            "minecraft:red_mushroom"
        };
        let Some(state) = registry.default_state(block) else {
            return;
        };
        let alpha = alpha as f32;
        let Some(head) = render::part_transform(
            mob,
            base,
            old,
            synced,
            alpha,
            camera,
            &crate::game::client_side::ClientAtRef { g: self, lp },
            "head",
        ) else {
            return;
        };
        let unit = Mat4::from_translation(Vec3::splat(-0.5));
        let flip = Mat4::from_scale(Vec3::new(-1.0, -1.0, 1.0));
        let at = |x: f32, y: f32, z: f32| Mat4::from_translation(Vec3::new(x, y, z));
        let spin = |degrees: f32| Mat4::from_rotation_y(degrees.to_radians());
        let riding = self.mob_riding(base.id.get());
        let root = render::base_transform(mob, base, old, synced, riding, alpha, camera, offset);
        let transforms = [
            root * at(0.2, -0.35, 0.5) * spin(-48.0) * flip * unit,
            root * at(0.2, -0.35, 0.5)
                * spin(42.0)
                * at(0.1, 0.0, -0.6)
                * spin(-48.0)
                * flip
                * unit,
            head * at(0.0, -0.7, -0.2) * spin(-78.0) * flip * unit,
        ];
        // The hurt tint reaches these blocks as it does the body (`hasRedOverlay`).
        let overlay = sunrise_client::overlay::living(0.0, render::red_overlay(mob));
        for t in transforms {
            let start = out.len();
            self.block_layer_vertices(state, 0, t, light, out);
            for vertex in &mut out[start..] {
                vertex.layer = overlay;
            }
        }
    }
    /// `ItemInHandLayer`: both hands through the item model pipeline. World
    /// draws take the held-item tint, level lighting and the mob's GPU path
    /// when supported. GUI previews light the projected quads themselves.
    pub(in crate::game::client_side) fn held_item_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        wire: u32,
        pose: &OwnedPose,
        mob: &Mob,
        base: &EntityBase,
        old: OldLiving,
        synced: MobSyncedRef<'_>,
        view: MobView,
        offset: glam::DVec3,
        in_world: bool,
        hidden_layers: StockLayerMask,
        mut skin: Option<&mut super::creatures::Skinned>,
        out: &mut Vec<Vertex>,
    ) {
        let MobView {
            camera,
            alpha,
            light,
        } = view;
        let rides = self.mob_rides();
        let (origins, origin_count) = layer_origins(
            mob,
            base,
            old,
            synced,
            alpha as f32,
            camera,
            offset,
            in_world,
        );
        let mut body_poses = sunrise_sim::mobs::anim::Poses::pooled();
        // ItemInHandLayer submits with OverlayTexture.NO_OVERLAY: no hurt tint.
        for (slot, off_hand) in [
            (sunrise_items::equipment::MAINHAND, false),
            (sunrise_items::equipment::OFFHAND, true),
        ] {
            let hand = if off_hand { Hand::Off } else { Hand::Main };
            if hidden_layers.contains(StockLayer::HeldItem(hand)) {
                continue;
            }
            let Some(stack) = mob.extra.slot_stack(slot) else {
                continue;
            };
            let item = &stack.item;
            let left = off_hand != synced.main_arm_left();
            // PlayerItemInHandLayer.submitArmWithItem (avatars only): a spyglass
            // in use, with no swing in progress, is held to the eye (`heldOnHead`).
            let spyglass_to_eye = (&*mob.kind.id == "minecraft:player"
                || mob.species() == Species::Mannequin)
                && off_hand == synced.using_off_hand()
                && mob.extra.using_item > 0
                && sunrise_sim::mobs::anim::state(
                    mob,
                    base,
                    synced,
                    rides.vehicle(wire),
                    rides.passenger_count(wire) > 0,
                    alpha as f32,
                    old,
                )
                .swing
                    < 1.0e-5
                && self.stack_scopes(lp, stack);
            let mut poses = [glam::Mat4::IDENTITY; sunrise_sim::mobs::illusioner::COPIES];
            let pose_count = if spyglass_to_eye {
                let Some(t) = render::held_to_eye_matrix(
                    mob,
                    base,
                    old,
                    synced,
                    alpha as f32,
                    camera,
                    &crate::game::client_side::ClientAtRef { g: self, lp },
                    left,
                ) else {
                    continue;
                };
                poses[0] = t;
                1
            } else {
                let n = render::held_item_transforms_at(
                    mob,
                    base,
                    old,
                    synced,
                    alpha as f32,
                    &origins[..origin_count],
                    &crate::game::client_side::ClientAtRef { g: self, lp },
                    left,
                    &mut body_poses,
                    &mut poses,
                );
                if n == 0 {
                    continue;
                }
                n
            };
            let slot = if off_hand {
                sunrise_sim::mobs::gear::OFF
            } else {
                sunrise_sim::mobs::gear::MAIN
            };
            let local_player = self.is_local_avatar(wire, mob);
            let mut stack: Cow<'_, ItemStack> = if local_player {
                let Some(stack) = self.common.stack_in(
                    &lp.common,
                    if off_hand {
                        sunrise_gameplay_common::game::held_items::OFFHAND_SLOT
                    } else {
                        lp.common.pl.selected
                    },
                ) else {
                    continue;
                };
                Cow::Borrowed(stack)
            } else if mob.species() == Species::Witch
                && sunrise_sim::mobs::witch::holds_potion(item)
                && &**item != "minecraft:potion"
            {
                // A drinking witch's main hand holds the potion's type, drawn as a potion item.
                Cow::Owned(ItemStack::new("minecraft:potion", 1).with_potion(item))
            } else {
                // The stack the equipment packet (or the mob's own AI) left:
                // its components are what the item model reads, a loaded
                // crossbow's `charged_projectiles` included.
                let Some(stack) = render::held_item_stack(&mob.extra, off_hand) else {
                    continue;
                };
                Cow::Borrowed(stack)
            };
            if !local_player && sunrise_sim::mobs::gear::enchanted(mob, slot) {
                // The gear's enchantments are not tracked, only that it has some.
                stack.to_mut().enchant("minecraft:unbreaking", 1);
            }
            if &**item == "minecraft:crossbow" && mob.extra.flag2 {
                stack.to_mut().data_mut().charged = vec![ItemStack::new("minecraft:arrow", 1)];
            }
            use sunrise_assets::item_model::DisplayContext as Context;
            // PandaHoldsItemLayer, FoxHeldItemLayer and DolphinCarryingItemLayer
            // show the item as it lies on the ground.
            let (context, ordinal) = match (mob.species(), left) {
                // The spyglass held to the eye is the HEAD display.
                _ if spyglass_to_eye => (Context::Head, 5),
                (Species::Panda | Species::Fox | Species::Witch | Species::Dolphin, _) => {
                    (Context::Ground, 7)
                }
                (_, true) => (Context::ThirdPersonLeftHand, 1),
                (_, false) => (Context::ThirdPersonRightHand, 2),
            };
            let in_use = off_hand == synced.using_off_hand() && mob.extra.using_item > 0;
            // A static stack's state is memoized by context; one in use resolves as the GUI's does.
            let memo_key = (!in_use)
                .then(|| self.world_item_key(&stack, context))
                .flatten();
            let cached = self.cached_world_item(memo_key);
            let mut state: Cow<'_, ItemRenderState> = match &cached {
                Some(cached) => Cow::Borrowed(&**cached),
                None => {
                    let state = self.resolve_held_item(
                        lp,
                        wire,
                        pose,
                        mob,
                        synced,
                        &stack,
                        off_hand,
                        local_player,
                        in_use,
                        context,
                        ordinal,
                    );
                    self.record_world_item(memo_key, &state);
                    Cow::Owned(state)
                }
            };
            if in_world {
                let entity_id = if local_player {
                    self.own_entity_id(lp) as u32
                } else {
                    wire
                };
                let hand = if off_hand {
                    mod_api::Hand::Off
                } else {
                    mod_api::Hand::Main
                };
                if let Some(rgb) =
                    self.held_item_tint(lp, &state, &stack, entity_id, hand, alpha as f32)
                {
                    state.to_mut().set_held_tint(rgb);
                }
                if let Some(skinned) = skin.as_deref_mut()
                    && self.skin_item_into(lp, &state, &poses[..pose_count], light, skinned)
                {
                    continue;
                }
                self.submit_item_world_poses(lp, &state, &poses[..pose_count], light, out);
            } else {
                self.submit_item_unlit_poses(&state, &poses[..pose_count], light, out);
            }
        }
    }
    /// `ItemInHandLayer`'s model for one hand of `mob` with its `ItemOwner` and level (memo miss).
    #[allow(clippy::too_many_arguments)]
    fn resolve_held_item(
        &self,
        lp: &crate::game::ClientTurn,
        wire: u32,
        pose: &OwnedPose,
        mob: &Mob,
        synced: MobSyncedRef<'_>,
        stack: &ItemStack,
        off_hand: bool,
        local_player: bool,
        in_use: bool,
        context: sunrise_assets::item_model::DisplayContext,
        ordinal: i32,
    ) -> ItemRenderState {
        let mut owner = super::item_draw::owner_at(
            [pose.pos.x, pose.pos.y, pose.pos.z],
            mob.body_yaw,
            &mob.kind.id,
        );
        owner.entity_id = if local_player {
            u32::try_from(self.own_entity_id(lp)).ok()
        } else {
            Some(wire)
        };
        owner.fishing_cast_with_this_item = if local_player {
            self.cast_rod(lp).is_some() && self.main_hand_rod(lp) != off_hand
        } else {
            let active = self
                .client
                .replicas
                .iter_hook_owners()
                .filter(|(_, m)| m.owner_fishing);
            fishing_cast_item(
                wire,
                active.map(|(_, m)| m.owner),
                mob.extra.main_hand_stack().is_some_and(|s| {
                    self.stack_can_perform(
                        lp,
                        s,
                        ability::FISHING_ROD_CAST,
                        &*s.item == "minecraft:fishing_rod",
                    )
                }),
                off_hand,
            )
        };
        owner.main_arm_left = synced.main_arm_left();
        if in_use {
            owner.using_this_item = true;
            owner.use_duration = 72_000;
            owner.use_item_remaining_ticks = 72_000 - mob.extra.using_item;
            owner.crossbow_charge_duration = 25;
        }
        // `updateForLiving`: seeded by the entity id plus the context ordinal.
        let seed = wire as i32 + ordinal;
        let hand = if off_hand {
            sunrise_client::cit::Hand::Off
        } else {
            sunrise_client::cit::Hand::Main
        };
        self.resolve_item_in_hand(lp, stack, context, Some(&owner), seed, hand)
    }
    /// `CustomHeadLayer`: non-armour items worn in the head slot (carved
    /// pumpkins, mob skulls and player heads, or custom blocks) on players
    /// and mobs.
    pub(in crate::game::client_side) fn head_item_geometry(
        &self,
        lp: &crate::game::ClientTurn,
        wire: u32,
        pose: &OwnedPose,
        mob: &Mob,
        base: &EntityBase,
        old: OldLiving,
        synced: MobSyncedRef<'_>,
        camera: glam::DVec3,
        offset: glam::DVec3,
        alpha: f64,
        light: u32,
        lit: bool,
        out: &mut Vec<Vertex>,
    ) {
        // The layer also draws on an invisible mob.
        let species = mob.species();
        if species == Species::SnowGolem
            || sunrise_sim::mobs::species::body_slot(species)
            || sunrise_sim::mobs::equine::is_equine(species)
            || sunrise_sim::mobs::raider::is_captain(mob)
        {
            return;
        }
        let rides = self.mob_rides();
        let local_player = self.is_local_avatar(wire, mob);
        let mut stack = if local_player {
            let Some(stack) = &lp.common.pl.armor[0] else {
                return;
            };
            stack.clone()
        } else if let Some(stack) = mob.extra.slot_stack(sunrise_items::equipment::HEAD) {
            stack.clone()
        } else {
            return;
        };
        // Helmets are drawn by HumanoidArmorLayer, not CustomHeadLayer
        // (LivingEntityRenderer.extractRenderState: HumanoidArmorLayer.shouldRender).
        if sunrise_sim::item_sync::equippable(&stack, self.common.res.items())
            .is_some_and(|e| e.asset_id.is_some() && e.slot == "head")
        {
            return;
        }
        if !local_player && sunrise_sim::mobs::gear::enchanted(mob, sunrise_sim::mobs::gear::HEAD) {
            stack.enchant("minecraft:unbreaking", 1);
        }
        let (origins, origin_count) =
            layer_origins(mob, base, old, synced, alpha as f32, camera, offset, lit);
        let mut heads = [glam::Mat4::IDENTITY; sunrise_sim::mobs::illusioner::COPIES];
        let head_count = render::part_transforms_at(
            mob,
            base,
            old,
            synced,
            alpha as f32,
            &origins[..origin_count],
            &crate::game::client_side::ClientAtRef { g: self, lp },
            "head",
            &mut heads,
        );
        if head_count == 0 {
            return;
        }
        if let Some(kind) = sunrise_gameplay_common::game::armor_stands_common::skull_kind(
            &self.client.client_pack.item_renderer.models,
            &stack.item,
        ) {
            // Only the renderers that add a `CustomHeadLayer` draw a skull:
            // the humanoid mobs, the illagers, the villagers, the copper golem
            // and the avatars.
            if !(&*mob.kind.id == "minecraft:player"
                || matches!(
                    species,
                    Species::Zombie
                        | Species::Husk
                        | Species::Drowned
                        | Species::ZombieVillager
                        | Species::Skeleton
                        | Species::Stray
                        | Species::Bogged
                        | Species::Parched
                        | Species::WitherSkeleton
                        | Species::Piglin
                        | Species::PiglinBrute
                        | Species::ZombifiedPiglin
                        | Species::Pillager
                        | Species::Vindicator
                        | Species::Evoker
                        | Species::Illusioner
                        | Species::Villager
                        | Species::WanderingTrader
                        | Species::CopperGolem
                        | Species::Mannequin
                ))
            {
                return;
            }
            // translateToHead, the renderer's `skullYOffset` (the villager's
            // `CUSTOM_HEAD_TRANSFORMS`), then the skull's SKULL_SCALE.
            let y_offset = if species == Species::Villager {
                -0.074_218_75
            } else {
                0.0
            };
            let mut poses = [glam::Mat4::IDENTITY; sunrise_sim::mobs::illusioner::COPIES];
            for (&head, dst) in heads[..head_count].iter().zip(&mut poses) {
                *dst = head
                    * glam::Mat4::from_translation(glam::Vec3::new(0.0, y_offset, 0.0))
                    * glam::Mat4::from_scale(glam::Vec3::splat(1.1875));
            }
            let mount = rides
                .vehicle(wire)
                .and_then(|id| self.client.replicas.key_by_wire_i32(id as i32))
                .and_then(|key| lp.common.lv.bodies.mobs.get(key));
            let special = sunrise_assets::item_model::SpecialModel {
                kind: if kind == "player" {
                    sunrise_assets::item_model::SpecialKind::PlayerHead
                } else {
                    sunrise_assets::item_model::SpecialKind::Head {
                        kind: kind.to_owned(),
                        texture: None,
                        animation: worn_head_animation(
                            mob,
                            base,
                            synced,
                            rides.vehicle(wire),
                            rides.passenger_count(wire) > 0,
                            mount,
                            alpha as f32,
                            old,
                        ),
                    }
                },
            };
            let mut sink = sunrise_client::item_render::WorldSink {
                out,
                light,
                lights: if lit {
                    Some(sunrise_client::block_entity_render::diffuse_lights(
                        self.nether_lighting(lp),
                    ))
                } else {
                    None
                },
                glint: self.glint(),
                tier: 0,
            };
            let profile = stack
                .extra
                .as_deref()
                .and_then(|d| {
                    d.preserved_components()
                        .iter()
                        .find(|(k, _)| k == "minecraft:profile")
                })
                .map(|(_, t)| sunrise_game_data::scoreboard::tag_to_json(t))
                .unwrap_or(serde_json::Value::Null);
            self.client
                .client_pack
                .item_renderer
                .submit_special_head_poses(
                    &special,
                    &profile,
                    &poses[..head_count],
                    &self.client.gui.atlas.sprites,
                    &self.item_host(),
                    &mut sink,
                );
            return;
        }
        use sunrise_assets::item_model::DisplayContext;
        let mut owner = super::item_draw::owner_at(
            [pose.pos.x, pose.pos.y, pose.pos.z],
            mob.body_yaw,
            &mob.kind.id,
        );
        owner.entity_id = if local_player {
            u32::try_from(self.own_entity_id(lp)).ok()
        } else {
            Some(wire)
        };
        let seed = wire as i32 + 5;
        let state = self.resolve_item(lp, &stack, DisplayContext::Head, Some(&owner), seed);
        let mut poses = [glam::Mat4::IDENTITY; sunrise_sim::mobs::illusioner::COPIES];
        for (&head, dst) in heads[..head_count].iter().zip(&mut poses) {
            *dst = head
                * glam::Mat4::from_translation(glam::Vec3::new(0.0, -0.25, 0.0))
                * glam::Mat4::from_rotation_y(std::f32::consts::PI)
                * glam::Mat4::from_scale(glam::Vec3::new(0.625, -0.625, -0.625));
        }
        if lit {
            self.submit_item_world_poses(lp, &state, &poses[..head_count], light, out);
        } else {
            self.submit_item_unlit_poses(&state, &poses[..head_count], light, out);
        }
    }
}

/// `LivingEntityRenderer.extractRenderState`'s `wornHeadAnimationPos`: the
/// walk position of the living mob `mount` carries the wearer on (a boat or
/// minecart is no mob, so it is not found), else the wearer's own.
fn worn_head_animation(
    wearer: &Mob,
    wearer_base: &EntityBase,
    synced: MobSyncedRef<'_>,
    vehicle: Option<u32>,
    ridden: bool,
    mount: Option<&Mob>,
    alpha: f32,
    old: OldLiving,
) -> f32 {
    mount.map_or_else(
        || {
            sunrise_sim::mobs::anim::state(wearer, wearer_base, synced, vehicle, ridden, alpha, old)
                .pos
        },
        |v| sunrise_sim::mobs::anim::walk_position(v, alpha),
    )
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Mat4, Vec3};

    /// A mob of the prepared resources' type `kind` (None without them).
    fn mob(kind: &str) -> Option<sunrise_sim::mobs::Mob> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/sunrise-client")
            .join(sunrise_core::VANILLA_VERSION);
        let types = sunrise_sim::mobs::MobTypes::load(&root).ok()?;
        let t = std::sync::Arc::new(types.types.get(kind)?.clone());
        Some(sunrise_sim::mobs::Mob::new(t, 0.0))
    }

    #[test]
    fn remote_fishing_rod_cast_follows_owner_and_holding_hand() {
        let owners = [7, 12];
        assert!(fishing_cast_item(7, owners.into_iter(), true, false));
        assert!(!fishing_cast_item(7, owners.into_iter(), true, true));
        assert!(fishing_cast_item(12, owners.into_iter(), false, true));
        assert!(!fishing_cast_item(12, owners.into_iter(), false, false));
        assert!(!fishing_cast_item(8, owners.into_iter(), true, false));
        assert!(!fishing_cast_item(7, [].into_iter(), true, false));
    }

    #[test]
    fn a_worn_head_follows_the_living_vehicle() {
        let (Some(mut wearer), Some(mut horse)) = (mob("minecraft:zombie"), mob("minecraft:horse"))
        else {
            return;
        };
        let mut synced = sunrise_sim::mobs::MobSyncedWork::for_mob(&wearer, None);
        let base = EntityBase::new(
            mod_api::EntityId::new(1).unwrap(),
            wearer.kind.type_key,
            [0, 0, 0, 1],
            sunrise_core::geometry::Vec3::ZERO,
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        );
        wearer.limb_position = 1.0;
        wearer.limb_speed = 0.5;
        let old = OldLiving {
            pos: base.position(),
            yaw: base.yaw,
            pitch: base.pitch,
            head_yaw: wearer.head_yaw,
            body_yaw: wearer.body_yaw,
        };
        horse.limb_position = 4.0;
        horse.limb_speed = 1.0;
        // Walking on its own: its own position (1 - 0.5 * 0.5).
        assert_eq!(
            worn_head_animation(&wearer, &base, synced.read(), None, false, None, 0.5, old),
            0.75
        );
        // Riding the horse (a passenger's own position is 0): the horse's.
        wearer.extra.passenger = true;
        assert_eq!(
            worn_head_animation(&wearer, &base, synced.read(), None, false, None, 0.5, old),
            0.0
        );
        assert_eq!(
            worn_head_animation(
                &wearer,
                &base,
                synced.read(),
                Some(7),
                false,
                Some(&horse),
                0.5,
                old
            ),
            3.5
        );
        // Dead wearer, living vehicle: the vehicle's.
        synced.set_health(0.0);
        assert_eq!(
            worn_head_animation(
                &wearer,
                &base,
                synced.read(),
                Some(7),
                false,
                Some(&horse),
                0.5,
                old
            ),
            3.5
        );
    }

    /// One plane of a cross model, turned 45 degrees about Y, as its two baked faces. Face
    /// `a` is wound towards (1, 0, 1), face `b` the other way, but their baked `facing` is the
    /// nearest axis: south and north. The eye (the origin) looks at the plane from a side
    /// that is on `a`'s front yet north of the plane, or the mirror of that, so a cull by
    /// `facing` keeps the face a culling pipeline drops.
    #[test]
    fn cross_planes_keep_the_face_wound_towards_the_eye() {
        let vertex = |pos: Vec3, normal: [i8; 4]| Vertex {
            pos: pos.to_array(),
            uv: [0.0; 2],
            layer: 0,
            color: u32::MAX,
            light: 0,
            normal,
            glint_uv: [0.0; 2],
        };
        let along = Vec3::new(1.0, 0.0, -1.0);
        for (to_eye, a_seen) in [
            (Vec3::new(2.0, 0.0, -1.0), true),
            (Vec3::new(-2.0, 0.0, 1.0), false),
        ] {
            let corner = -to_eye - (along + Vec3::Y) * 0.5;
            let a = [
                corner,
                corner + along,
                corner + along + Vec3::Y,
                corner + Vec3::Y,
            ];
            let b = [
                corner,
                corner + Vec3::Y,
                corner + along + Vec3::Y,
                corner + along,
            ];
            let mut out: Vec<Vertex> = a.iter().map(|p| vertex(*p, [0, 0, 127, 127])).collect();
            out.extend(b.iter().map(|p| vertex(*p, [0, 0, -127, 127])));
            cull_back_quads(&mut out, 0);
            let kept: Vec<[f32; 3]> = out.iter().map(|v| v.pos).collect();
            let expected = if a_seen { a } else { b };
            assert_eq!(
                kept,
                expected.map(|p| p.to_array()),
                "eye on the {to_eye} side"
            );
        }
    }

    #[test]
    fn carried_block_vertices_match_vanilla_block_coordinates() {
        // Captured from 26.3 CarriedBlockLayer.submit with an identity PoseStack:
        // origin, three unit axes, opposite corner, and the block's center.
        let samples = [
            (Vec3::ZERO, Vec3::new(0.3535534, 0.8636924, -0.68587124)),
            (Vec3::X, Vec3::new(0.0, 0.9846148, -1.0181028)),
            (Vec3::Y, Vec3::new(0.3535534, 0.3938461, -0.8568813)),
            (Vec3::Z, Vec3::new(0.0, 0.74277, -0.35363975)),
            (Vec3::ONE, Vec3::new(-0.3535534, 0.3938461, -0.85688126)),
            (Vec3::splat(0.5), Vec3::new(0.0, 0.6287693, -0.77137625)),
        ];
        let bases = [
            Mat4::IDENTITY,
            Mat4::from_translation(Vec3::new(3.0, 2.0, -7.0))
                * Mat4::from_rotation_y(1.2)
                * Mat4::from_scale(Vec3::new(-1.0, -1.0, 1.0)),
        ];
        for base in bases {
            let block = carried_block_matrix(base);
            for (point, expected) in samples {
                let actual = block.transform_point3(point);
                let expected = base.transform_point3(expected);
                assert!(
                    actual.abs_diff_eq(expected, 1e-6),
                    "{actual:?} != {expected:?}"
                );
            }
        }
        // `antenna_block_matrix` with an identity head, from the 26.3 expressions:
        // `UNIT_CUBE_BOTTOM_CENTER_TO_ANTENNA_CENTER` (`translate(-0.5, 0, -0.5)`
        // then `rotateAround(Z 180, 0.5, 0.5, 0.5)`) sends (x, y, z) to
        // (0.5 - x, 1 - y, z - 0.5), the antenna drops it 1.75, and
        // `createFlowerBedModel`'s quarter block lands on (-0.25, 0, 0.25) because
        // the Z-180 turn flips it.
        let antenna = [
            (Vec3::ZERO, Vec3::new(0.5, -0.75, -0.5)),
            (Vec3::X, Vec3::new(-0.5, -0.75, -0.5)),
            (Vec3::Y, Vec3::new(0.5, -1.75, -0.5)),
            (Vec3::Z, Vec3::new(0.5, -0.75, 0.5)),
            (Vec3::ONE, Vec3::new(-0.5, -1.75, 0.5)),
            (Vec3::splat(0.5), Vec3::new(0.0, -1.25, 0.0)),
        ];
        for (shifted, shift) in [(false, Vec3::ZERO), (true, Vec3::new(-0.25, 0.0, 0.25))] {
            for base in bases {
                let m = antenna_block_matrix(base, shifted);
                for (point, expected) in antenna {
                    let actual = m.transform_point3(point);
                    let expected = base.transform_point3(expected + shift);
                    assert!(
                        actual.abs_diff_eq(expected, 1e-6),
                        "{actual:?} != {expected:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn swallowed_block_uses_vanilla_lift_and_baby_scale() {
        let base = glam::Mat4::from_translation(glam::Vec3::new(3.0, 4.0, -2.0))
            * glam::Mat4::from_rotation_y(0.7)
            * glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0));
        for baby in [false, true] {
            let size = if baby { 0.5 } else { 1.0 };
            let block = block_transform(base, baby);
            for (point, expected) in [
                (glam::Vec3::ZERO, glam::Vec3::new(-0.5, 0.518, 0.5)),
                (glam::Vec3::ONE, glam::Vec3::new(0.5, -0.482, -0.5)),
            ] {
                let actual = block.transform_point3(point);
                let expected = base.transform_point3(expected * size);
                assert!(actual.abs_diff_eq(expected, 1e-5), "baby={baby}");
            }
            assert!(block.transform_vector3(glam::Vec3::Y).y > 0.0);
        }
    }

    #[test]
    fn swallowed_tnt_flashes_white_over_hurt_using_the_interpolated_fuse() {
        let white = sunrise_client::overlay::WHITE + 15;
        assert_eq!(block_overlay(-1, 0.0, false), 0);
        assert_eq!(block_overlay(-1, 0.0, true), 1);
        assert_eq!(block_overlay(9, 0.0, true), white);
        assert_eq!(block_overlay(9, 0.5, false), 0);
        assert_eq!(block_overlay(9, 0.5, true), 1);
        assert_eq!(block_overlay(0, 0.5, false), white);
    }

    /// A display copy's swallowed block flashes neither white nor red.
    #[test]
    fn a_swallowed_block_drawn_with_no_overlay_flashes_neither_white_nor_red() {
        assert_eq!(swallowed_block_overlay(0, 0.5, false, || true), 0);
        assert_eq!(swallowed_block_overlay(-1, 0.0, true, || true), 0);
        assert_eq!(
            swallowed_block_overlay(0, 0.5, false, || false),
            sunrise_client::overlay::WHITE + 15
        );
        assert_eq!(swallowed_block_overlay(-1, 0.0, true, || false), 1);
    }

    #[test]
    fn contained_block_emission_preserves_brighter_light_and_the_sky_channel() {
        assert_eq!(block_light(0x2050, 1), 0x2050);
        assert_eq!(block_light(0x2050, 7), 0x7050);
        assert_eq!(block_light(0x0070, 0), 0x0070);
    }
}
